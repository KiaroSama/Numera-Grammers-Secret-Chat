use super::*;
use std::io::Write;
pub fn safe_file_name(value: &str) -> String {
    let name = value.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = name
        .chars()
        .map(|c| {
            let is_ctrl = c < ' ' || c == '\x7f' || ('\u{80}'..='\u{9f}').contains(&c);
            let is_bidi = matches!(
                c,
                '\u{061c}'
                    | '\u{200e}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
            );
            if is_ctrl || is_bidi || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_end_matches([' ', '.']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "file.bin".into();
    }
    let reserved = crate::media::is_windows_reserved_name(trimmed);
    let safe = if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    };
    const MAX_BYTES: usize = 128;
    if safe.len() <= MAX_BYTES {
        return safe;
    }
    let ext = safe
        .rfind('.')
        .filter(|&dot| dot > 0 && safe.len() - dot <= 16)
        .map(|dot| &safe[dot..])
        .unwrap_or("");
    let stem_budget = MAX_BYTES.saturating_sub(ext.len());
    let mut cut = stem_budget.min(safe.len() - ext.len());
    while cut > 0 && !safe.is_char_boundary(cut) {
        cut -= 1;
    }
    if cut == 0 {
        "file.bin".into()
    } else {
        let stem_cut = safe[..cut].trim_end_matches([' ', '.']);
        if stem_cut.is_empty() && ext.is_empty() {
            "file.bin".into()
        } else {
            format!("{stem_cut}{ext}")
        }
    }
}
pub(super) fn restrict_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|_| Error::Storage)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

pub(super) fn recover_tail(file: &mut std::fs::File) -> Result<()> {
    let length = file.metadata().map_err(|_| Error::Storage)?.len();
    if length == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::End(-1)).map_err(|_| Error::Storage)?;
    let mut last = [0];
    file.read_exact(&mut last).map_err(|_| Error::Storage)?;
    if last[0] == b'\n' {
        return Ok(());
    }
    let mut boundary = 0;
    let mut position = length;
    let mut buffer = [0; 4096];
    while position > 0 {
        let count =
            usize::try_from(position.min(buffer.len() as u64)).map_err(|_| Error::Storage)?;
        position -= count as u64;
        file.seek(SeekFrom::Start(position))
            .map_err(|_| Error::Storage)?;
        file.read_exact(&mut buffer[..count])
            .map_err(|_| Error::Storage)?;
        if let Some(index) = buffer[..count].iter().rposition(|byte| *byte == b'\n') {
            boundary = position + index as u64 + 1;
            break;
        }
    }
    file.seek(SeekFrom::Start(boundary))
        .map_err(|_| Error::Storage)?;
    let complete = match serde_json::from_reader::<_, serde::de::IgnoredAny>(
        Read::by_ref(file).take(length - boundary),
    ) {
        Ok(_) => true,
        Err(error) if error.is_io() => return Err(Error::Storage),
        Err(error) if error.is_eof() => false,
        Err(_) => return Err(Error::InvalidState),
    };
    if complete {
        file.seek(SeekFrom::End(0)).map_err(|_| Error::Storage)?;
        file.write_all(b"\n").map_err(|_| Error::Storage)?;
    } else {
        file.set_len(boundary).map_err(|_| Error::Storage)?;
    }
    file.sync_all().map_err(|_| Error::Storage)
}

pub(crate) struct ArchiveWorker {
    pub(super) archive: AutoSave,
    pub(super) id: i32,
    pub(super) lock: Arc<Mutex<ArchiveChat>>,
    pub(super) generation: u64,
    pub(super) changed: Arc<tokio::sync::Notify>,
}
impl ArchiveWorker {
    pub(crate) fn copy_source(
        &self,
        random_id: i64,
        source: &mut SourceReader,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<PathBuf> {
        use std::sync::atomic::Ordering;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Paused);
        }
        let stage = self.stage()?;
        let path = stage.path().join("source.bin");
        let mut temporary = crate::temporary::create(stage.path(), ".saved-copy-")?;
        source.rewind()?;
        let size = source.size;
        let copied = std::io::copy(&mut source.reader().take(size), &mut temporary)
            .map_err(|_| Error::Storage)?;
        if copied != size {
            return Err(Error::Media);
        }
        temporary.as_file().sync_all().map_err(|_| Error::Storage)?;
        temporary.persist(&path)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Paused);
        }
        self.publish(random_id, &path, &source.name)
    }
    fn current(&self, chat: &ArchiveChat) -> Result<()> {
        if chat.generation == self.generation {
            Ok(())
        } else {
            Err(Error::Paused)
        }
    }
    pub(crate) fn stage(&self) -> Result<Arc<tempfile::TempDir>> {
        let chat = self.lock.lock().map_err(|_| Error::Storage)?;
        self.current(&chat)?;
        let root = self.archive.folder.as_deref().ok_or(Error::Storage)?;
        fs::create_dir_all(root).map_err(|_| Error::Storage)?;
        tempfile::Builder::new()
            .prefix(".saved-download-")
            .tempdir_in(root)
            .map(Arc::new)
            .map_err(|_| Error::Storage)
    }
    pub(crate) async fn cancelled(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self
                .lock
                .lock()
                .map_or(true, |chat| chat.generation != self.generation)
            {
                return;
            }
            changed.await;
        }
    }
    pub(crate) fn publish(&self, random_id: i64, staged: &Path, name: &str) -> Result<PathBuf> {
        let chat = self.lock.lock().map_err(|_| Error::Storage)?;
        self.current(&chat)?;
        let directory = self.archive.chat_dir(self.id)?;
        let files = directory.join("files");
        match fs::symlink_metadata(&files) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(Error::Storage),
        }
        fs::create_dir_all(&files).map_err(|_| Error::Storage)?;
        restrict_directory(&files)?;
        let safe = safe_file_name(name);
        let mut published = None;
        for attempt in 0..10_000usize {
            let candidate = if attempt == 0 {
                files.join(format!("{random_id}-{safe}"))
            } else {
                files.join(format!("{random_id}-{attempt}-{safe}"))
            };
            match fs::hard_link(staged, &candidate) {
                Ok(()) => {
                    let _ = fs::remove_file(staged);
                    published = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                    let mut opts = crate::storage_file::no_follow_options();
                    opts.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        opts.mode(0o600);
                    }
                    let mut out = match opts.open(&candidate) {
                        Ok(file) => file,
                        Err(open_err) if open_err.kind() == std::io::ErrorKind::AlreadyExists => {
                            continue;
                        }
                        Err(_) => return Err(Error::Storage),
                    };
                    let copy_res = (|| -> std::io::Result<()> {
                        let mut src = crate::storage_file::open_regular_read(staged)?;
                        std::io::copy(&mut src, &mut out)?;
                        out.sync_all()?;
                        Ok(())
                    })();
                    if copy_res.is_err() {
                        drop(out);
                        let _ = fs::remove_file(&candidate);
                        return Err(Error::Storage);
                    }
                    let _ = fs::remove_file(staged);
                    published = Some(candidate);
                    break;
                }
                Err(_) => return Err(Error::Storage),
            }
        }
        let path = published.ok_or(Error::Capacity)?;
        crate::storage_file::sync_parent(&path).map_err(|_| Error::Storage)?;
        crate::storage_file::sync_parent(&path).map_err(|_| Error::Storage)?;
        self.archive.append_unlocked(&directory,&json!({"v":1,"type":"file","id":random_id,"path":path.to_str().ok_or(Error::Storage)?}))?;
        self.archive.settle_unlocked(self.id, random_id)?;
        Ok(path)
    }
}
