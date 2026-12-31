use super::encrypted::EncryptedRecords;
use crate::{
    error::{Error, Result},
    media::{MediaReference, SourceReader},
    storage_file::{MAX_STORE_BYTES, no_follow_options, open_regular_read},
};
mod encrypted_config;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
};
use zeroize::Zeroizing;
fn read_private_bounded(path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>> {
    let file = match open_regular_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Storage),
    };
    if file.metadata().map_err(|_| Error::Storage)?.len() > max_bytes as u64 {
        return Err(Error::Capacity);
    }
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Storage)?;
    if bytes.len() > max_bytes {
        return Err(Error::Capacity);
    }
    Ok(Some(bytes))
}

#[derive(Default)]
struct ArchiveChat {
    generation: u64,
    changed: Arc<tokio::sync::Notify>,
}
type ChatLocks = BTreeMap<PathBuf, Weak<Mutex<ArchiveChat>>>;
static CHAT_LOCKS: LazyLock<Mutex<ChatLocks>> = LazyLock::new(Mutex::default);
// Independently loaded settings and cloned archive workers must share the same
// transaction lock for the same physical conversation directory.
fn chat_lock(root: &Path, id: i32) -> Result<Arc<Mutex<ArchiveChat>>> {
    let root = canonical_archive_root(root)?;
    let mut locks = CHAT_LOCKS.lock().map_err(|_| Error::Storage)?;
    locks.retain(|_, lock| lock.strong_count() != 0);
    let slot = locks.entry(root.join(id.to_string())).or_default();
    if let Some(lock) = slot.upgrade() {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(ArchiveChat::default()));
    *slot = Arc::downgrade(&lock);
    Ok(lock)
}
// Resolve the existing physical ancestor before appending absent components.
// Creating the archive must not switch its registry identity (including trusted
// symlink aliases, Windows verbatim prefixes and lexical parent components).
fn canonical_archive_root(root: &Path) -> Result<PathBuf> {
    let mut ancestor = std::path::absolute(root).map_err(|_| Error::Storage)?;
    let mut missing = Vec::new();
    let mut physical = loop {
        match fs::canonicalize(&ancestor) {
            Ok(path) => break path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let component = ancestor
                    .components()
                    .next_back()
                    .ok_or(Error::Storage)?
                    .as_os_str()
                    .to_owned();
                missing.push(component);
                if !ancestor.pop() {
                    return Err(Error::Storage);
                }
            }
            Err(_) => return Err(Error::Storage),
        }
    };
    for component in missing.into_iter().rev() {
        if component == ".." {
            if !physical.pop() {
                return Err(Error::Storage);
            }
        } else if component != "." {
            physical.push(component);
        }
        // A lexical parent may reveal an existing alias beyond the original
        // missing ancestor. Resolve it before appending the remaining tail.
        match fs::canonicalize(&physical) {
            Ok(path) => physical = path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::Storage),
        }
    }
    Ok(physical)
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingFile {
    pub reference: Value,
    pub name: String,
}
#[derive(Clone, Default)]
pub struct AutoSave {
    folder: Option<PathBuf>,
    saved_in: Option<PathBuf>,
    encrypted: Option<Arc<EncryptedRecords>>,
}
impl AutoSave {
    fn with_recording(&self, enabled: bool) -> (Self, Value) {
        let mut next = self.clone();
        next.folder = if enabled { next.saved_in.clone() } else { None };
        let mut setting =
            json!({"folder":next.saved_in.as_ref().and_then(|p|p.to_str()),"on":enabled});
        if next.encrypted.is_some() {
            setting["encrypted"] = Value::Bool(true);
        }
        (next, setting)
    }

    fn check_root(&self, root: &Path) -> Result<()> {
        match &self.encrypted {
            Some(store) => store.ensure_owner(),
            None => EncryptedRecords::refuse_plaintext(root),
        }
    }
    fn check_plaintext_configured_root(root: &Path) -> Result<()> {
        match EncryptedRecords::refuse_plaintext(root) {
            // A regular file cannot contain an encrypted marker or receive archive writes.
            Err(Error::Storage) if fs::symlink_metadata(root).is_ok_and(|meta| meta.is_file()) => {
                Ok(())
            }
            result => result,
        }
    }

    /// Resolve paths when settings are installed; changing cwd cannot redirect a copy.
    pub fn load(setting: Option<Value>, default: Option<&Path>) -> Result<(Self, Option<Value>)> {
        if let Some(setting) = setting {
            let object = setting.as_object().ok_or(Error::InvalidState)?;
            let on = object
                .get("on")
                .and_then(Value::as_bool)
                .ok_or(Error::InvalidState)?;
            let saved_in = match object.get("folder") {
                Some(Value::String(path)) => {
                    Some(std::path::absolute(path).map_err(|_| Error::Storage)?)
                }
                Some(Value::Null) | None => None,
                _ => return Err(Error::InvalidState),
            };
            let folder = if on { saved_in.clone() } else { None };
            if object.get("encrypted").is_some() {
                return Err(Error::Authorization);
            }
            if let Some(path) = &saved_in {
                Self::check_plaintext_configured_root(path)?;
            }
            Ok((
                Self {
                    folder,
                    saved_in,
                    encrypted: None,
                },
                None,
            ))
        } else if let Some(path) = default {
            let path = std::path::absolute(path).map_err(|_| Error::Storage)?;
            Self::check_plaintext_configured_root(&path)?;
            let setting = json!({"folder":path.to_str().ok_or(Error::Storage)?,"on":true});
            Ok((
                Self {
                    folder: Some(path.clone()),
                    saved_in: Some(path),
                    encrypted: None,
                },
                Some(setting),
            ))
        } else {
            Ok((Self::default(), None))
        }
    }
    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }
    pub fn saved_in(&self) -> Option<&Path> {
        self.saved_in.as_deref()
    }
    pub fn enabled(folder: &Path) -> Result<(Self, Value)> {
        let path = std::path::absolute(folder).map_err(|_| Error::Storage)?;
        let setting = json!({"folder":path.to_str().ok_or(Error::Storage)?,"on":true});
        Self::check_plaintext_configured_root(&path)?;
        Ok((
            Self {
                folder: Some(path.clone()),
                saved_in: Some(path),
                encrypted: None,
            },
            setting,
        ))
    }
    pub fn disabled(&self) -> (Self, Value) {
        self.with_recording(false)
    }
    fn chat_dir(&self, id: i32) -> Result<PathBuf> {
        let root = self.folder.as_ref().ok_or(Error::Storage)?;
        self.check_root(root)?;
        let directory = root.join(id.to_string());
        match fs::symlink_metadata(&directory) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Error::Storage),
        }
        fs::create_dir_all(&directory).map_err(|_| Error::Storage)?;
        restrict_directory(&directory)?;
        Ok(directory)
    }
    pub fn files_dir(&self, id: i32) -> Result<PathBuf> {
        let directory = self.chat_dir(id)?.join("files");
        match fs::symlink_metadata(&directory) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Error::Storage),
        }
        fs::create_dir_all(&directory).map_err(|_| Error::Storage)?;
        restrict_directory(&directory)?;
        Ok(directory)
    }
    pub fn append(&self, id: i32, record: &Value) -> Result<()> {
        let Some(root) = self.folder.as_deref() else {
            return Ok(());
        };
        let lock = chat_lock(root, id)?;
        let _guard = lock.lock().map_err(|_| Error::Storage)?;
        let directory = self.chat_dir(id)?;
        self.append_unlocked(&directory, record)
    }
    fn append_unlocked(&self, directory: &Path, record: &Value) -> Result<()> {
        if let Some(store) = &self.encrypted {
            return store.append(directory, record);
        }
        let path = directory.join("messages.jsonl");
        let mut options = no_follow_options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).map_err(|_| Error::Storage)?;
        if !file.metadata().map_err(|_| Error::Storage)?.is_file() {
            return Err(Error::Storage);
        }
        let mut encoded = serde_json::to_vec(record).map_err(|_| Error::Storage)?;
        encoded.push(b'\n');
        file.lock().map_err(|_| Error::Storage)?;
        let result = (|| {
            if file.metadata().map_err(|_| Error::Storage)?.len() >= MAX_STORE_BYTES as u64 {
                return Err(Error::Capacity);
            }
            recover_tail(&mut file)?;
            let original = file.metadata().map_err(|_| Error::Storage)?.len();
            if original.saturating_add(encoded.len() as u64) > MAX_STORE_BYTES as u64 {
                return Err(Error::Capacity);
            }
            file.seek(SeekFrom::End(0)).map_err(|_| Error::Storage)?;
            let append = file.write_all(&encoded).and_then(|()| file.sync_all());
            if append.is_err() {
                let _ = file.set_len(original);
                let _ = file.sync_all();
            }
            append.map_err(|_| Error::Storage)
        })();
        let unlocked = file.unlock().map_err(|_| Error::Storage);
        result.and(unlocked)
    }
    pub fn read(&self, id: i32) -> Result<Vec<Value>> {
        let Some(folder) = &self.saved_in else {
            return Ok(Vec::new());
        };
        let lock = chat_lock(folder, id)?;
        let _guard = lock.lock().map_err(|_| Error::Storage)?;
        self.check_root(folder)?;
        let directory = folder.join(id.to_string());
        let bytes = if let Some(store) = &self.encrypted {
            store.read_log(&directory)?
        } else {
            read_private_bounded(&directory.join("messages.jsonl"), MAX_STORE_BYTES)?
                .map(Zeroizing::new)
        };
        let Some(bytes) = bytes else {
            return Ok(Vec::new());
        };
        let mut records: Vec<Value> = Vec::new();
        let mut indexes: BTreeMap<String, usize> = BTreeMap::new();
        let mut lines = bytes.split(|byte| *byte == b'\n').peekable();
        while let Some(line) = lines.next() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let record = match serde_json::from_slice::<Value>(line) {
                Ok(record) => record,
                // A crash may interrupt the last record before its newline is written.
                Err(error)
                    if self.encrypted.is_none() && error.is_eof() && lines.peek().is_none() =>
                {
                    break;
                }
                Err(_) => return Err(Error::InvalidState),
            };
            let Some(id) = record.get("id") else { continue };
            let identity = serde_json::to_string(id).map_err(|_| Error::InvalidState)?;
            if record.get("type").and_then(Value::as_str) == Some("file") {
                if let Some(index) = indexes.get(&identity).copied() {
                    let original: &mut Value = &mut records[index];
                    if let Some(object) = original.as_object_mut() {
                        object.insert(
                            "file".into(),
                            record.get("path").cloned().unwrap_or(Value::Null),
                        );
                    }
                }
            } else if let Some(index) = indexes.get(&identity).copied() {
                let file = records[index].get("file").cloned();
                records[index] = record;
                if let (Some(file), Some(object)) = (file, records[index].as_object_mut()) {
                    object.insert("file".into(), file);
                }
            } else {
                indexes.insert(identity, records.len());
                records.push(record);
            }
        }
        Ok(records)
    }
    pub fn delete(&self, id: i32) -> Result<()> {
        if let Some(folder) = &self.saved_in {
            self.check_root(folder)?;
            let lock = chat_lock(folder, id)?;
            let mut guard = lock.lock().map_err(|_| Error::Storage)?;
            guard.generation = guard.generation.checked_add(1).ok_or(Error::Capacity)?;
            guard.changed.notify_waiters();
            let path = folder.join(id.to_string());
            if let Some(store) = &self.encrypted {
                store.invalidate_dir(&path);
            }
            match fs::remove_dir_all(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(Error::Storage),
            }
        }
        Ok(())
    }
    pub fn owe(
        &self,
        id: i32,
        random_id: i64,
        reference: &MediaReference,
        name: &str,
    ) -> Result<()> {
        let Some(root) = self.folder.as_deref() else {
            return Ok(());
        };
        let lock = chat_lock(root, id)?;
        let _guard = lock.lock().map_err(|_| Error::Storage)?;
        let _ = self.chat_dir(id)?;
        let mut owed = self.pending_unlocked(id)?;
        owed.insert(
            random_id.to_string(),
            PendingFile {
                reference: reference.to_json()?,
                name: safe_file_name(name),
            },
        );
        self.write_pending(id, &owed)
    }
    pub fn settle(&self, id: i32, random_id: i64) -> Result<()> {
        let root = self.folder.as_deref().ok_or(Error::Storage)?;
        let lock = chat_lock(root, id)?;
        let _guard = lock.lock().map_err(|_| Error::Storage)?;
        let _ = self.chat_dir(id)?;
        self.settle_unlocked(id, random_id)
    }
    fn settle_unlocked(&self, id: i32, random_id: i64) -> Result<()> {
        let mut owed = self.pending_unlocked(id)?;
        if owed.remove(&random_id.to_string()).is_some() {
            self.write_pending(id, &owed)?;
        }
        Ok(())
    }
    pub fn pending(&self, id: i32) -> Result<BTreeMap<String, PendingFile>> {
        let root = self.folder.as_deref().ok_or(Error::Storage)?;
        let lock = chat_lock(root, id)?;
        let _guard = lock.lock().map_err(|_| Error::Storage)?;
        let _ = self.chat_dir(id)?;
        self.pending_unlocked(id)
    }
    fn pending_unlocked(&self, id: i32) -> Result<BTreeMap<String, PendingFile>> {
        let directory = self.chat_dir(id)?;
        let bytes = if let Some(store) = &self.encrypted {
            store.read_pending(&directory)?
        } else {
            read_private_bounded(&directory.join("pending.json"), MAX_STORE_BYTES)?
                .map(Zeroizing::new)
        };
        match bytes {
            Some(bytes) => {
                crate::storage::strict::unique_map_from_slice::<i64, PendingFile>(&bytes)
                    .map(|entries| {
                        entries
                            .into_iter()
                            .map(|(id, record)| (id.to_string(), record))
                            .collect()
                    })
                    .map_err(|_| Error::InvalidState)
            }
            None => Ok(BTreeMap::new()),
        }
    }
    fn write_pending(&self, id: i32, owed: &BTreeMap<String, PendingFile>) -> Result<()> {
        let directory = self.chat_dir(id)?;
        if let Some(store) = &self.encrypted {
            let bytes = Zeroizing::new(serde_json::to_vec(owed).map_err(|_| Error::Storage)?);
            return store.write_pending(&directory, &bytes);
        }
        let path = directory.join("pending.json");
        if owed.is_empty() {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(Error::Storage),
            }
            return Ok(());
        }
        crate::temporary::cleanup(&directory, ".saved-pending-");
        let mut temporary = crate::temporary::create(&directory, ".saved-pending-")?;
        let bytes = Zeroizing::new(serde_json::to_vec(owed).map_err(|_| Error::Storage)?);
        if bytes.len() > MAX_STORE_BYTES {
            return Err(Error::Capacity);
        }
        temporary
            .write_all(&bytes)
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|_| Error::Storage)?;
        temporary.persist(&path)?;
        Ok(())
    }
    pub fn owed_downloads(&self) -> Result<Vec<(i32, i64, MediaReference, String)>> {
        let Some(folder) = &self.folder else {
            return Ok(Vec::new());
        };
        self.check_root(folder)?;
        let directories = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Error::Storage),
        };
        let mut result = Vec::new();
        for entry in directories {
            let entry = entry.map_err(|_| Error::Storage)?;
            if !entry.file_type().map_err(|_| Error::Storage)?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok(id) = name.parse::<i32>() else {
                continue;
            };
            if id == 0 || name != id.to_string() {
                continue;
            }
            for (random, owed) in self.pending(id)? {
                let random = random.parse().map_err(|_| Error::InvalidState)?;
                result.push((
                    id,
                    random,
                    MediaReference::from_json(owed.reference)?,
                    owed.name,
                ));
            }
        }
        Ok(result)
    }
    pub fn completed_file(&self, id: i32, random_id: i64, path: &Path) -> Result<()> {
        let Some(root) = self.folder.as_deref() else {
            return Ok(());
        };
        let lock = chat_lock(root, id)?;
        let _guard = lock.lock().map_err(|_| Error::Storage)?;
        let directory = self.chat_dir(id)?;
        self.append_unlocked(&directory,&json!({"v":1,"type":"file","id":random_id,"path":path.to_str().ok_or(Error::Storage)?}))?;
        self.settle_unlocked(id, random_id)
    }
    pub(crate) fn worker(&self, id: i32) -> Result<ArchiveWorker> {
        let root = self.folder.as_deref().ok_or(Error::Storage)?;
        let lock = chat_lock(root, id)?;
        let guard = lock.lock().map_err(|_| Error::Storage)?;
        let generation = guard.generation;
        let changed = Arc::clone(&guard.changed);
        drop(guard);
        Ok(ArchiveWorker {
            archive: self.clone(),
            id,
            lock,
            generation,
            changed,
        })
    }
    pub fn copy_source(
        &self,
        id: i32,
        random_id: i64,
        source: &mut SourceReader,
    ) -> Result<PathBuf> {
        let worker = self.worker(id)?;
        worker.copy_source(
            random_id,
            source,
            &std::sync::atomic::AtomicBool::new(false),
        )
    }
}

#[path = "store_io.rs"]
mod store_io;
pub(crate) use store_io::ArchiveWorker;
pub use store_io::safe_file_name;
use store_io::{recover_tail, restrict_directory};
