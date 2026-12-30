use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::Write,
    path::PathBuf,
};

use crate::export::{
    error::{ExportError, Result},
    model::{FileLocation, integer, string},
    model_peers::type_is,
};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum CacheKey {
    Primary(i64, i64),
    Other(i64, [u8; 32]),
}

pub fn compute_location_key(location: &FileLocation) -> (i64, i64) {
    let letter = string(&location.data, "thumb_size")
        .chars()
        .next()
        .map_or(0, |c| i64::from(c as u32));
    let t = if type_is(&location.data, "InputDocumentFileLocation") {
        2
    } else if type_is(&location.data, "InputPhotoFileLocation") {
        6
    } else {
        5
    };
    (
        i64::from(location.dc_id) | (t << 24) | if t == 5 { 0 } else { letter << 16 },
        if t == 5 {
            0
        } else {
            integer(&location.data, "id")
        },
    )
}

fn cache_key(location: &FileLocation) -> CacheKey {
    let key = compute_location_key(location);
    let t = (key.0 >> 24) & 0xFF;
    if t == 5 {
        use sha2::{Digest, Sha256};
        let mut sanitized = location.data.clone();
        if let Some(obj) = sanitized.as_object_mut() {
            obj.remove("file_reference");
        }
        let encoded = serde_json::to_vec(&sanitized).unwrap_or_default();
        CacheKey::Other(key.0, Sha256::digest(&encoded).into())
    } else {
        CacheKey::Primary(key.0, key.1)
    }
}

pub struct LoadedFileCache {
    limit: usize,
    map: BTreeMap<CacheKey, String>,
    list: VecDeque<CacheKey>,
}
impl Default for LoadedFileCache {
    fn default() -> Self {
        Self::new(100_000)
    }
}
impl LoadedFileCache {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            map: BTreeMap::new(),
            list: VecDeque::new(),
        }
    }
    pub fn save(&mut self, location: &FileLocation, path: String) {
        if !location.available() {
            return;
        }
        let key = cache_key(location);
        if self.map.insert(key.clone(), path).is_none() {
            self.list.push_back(key);
            if self.list.len() > self.limit
                && let Some(old) = self.list.pop_front()
            {
                self.map.remove(&old);
            }
        }
    }
    pub fn find(&self, location: &FileLocation) -> Option<&str> {
        if location.available() {
            self.map.get(&cache_key(location)).map(String::as_str)
        } else {
            None
        }
    }
}
pub struct LazyFile {
    path: PathBuf,
    handle: Option<LazyHandle>,
    staged: bool,
    finished: bool,
    max_bytes: Option<u64>,
    written: u64,
}
enum LazyHandle {
    Direct(fs::File),
    Staged(tempfile::NamedTempFile),
}
impl LazyHandle {
    fn file(&mut self) -> &mut fs::File {
        match self {
            Self::Direct(file) => file,
            Self::Staged(file) => file.as_file_mut(),
        }
    }
}
impl LazyFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            handle: None,
            staged: false,
            finished: false,
            max_bytes: None,
            written: 0,
        }
    }
    pub(super) fn staged(path: impl Into<PathBuf>) -> Self {
        Self {
            staged: true,
            ..Self::new(path)
        }
    }
    pub(super) fn staged_with_limit(path: impl Into<PathBuf>, limit: u64) -> Self {
        Self {
            max_bytes: Some(limit),
            ..Self::staged(path)
        }
    }
    pub(crate) fn begin_staged(&mut self) -> Result<()> {
        if self.handle.is_some() {
            return Err(ExportError::WriterState);
        }
        self.staged = true;
        self.finished = false;
        self.written = 0;
        Ok(())
    }
    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        let next = self
            .written
            .checked_add(u64::try_from(data.len()).map_err(|_| ExportError::InvalidRecord)?)
            .ok_or(ExportError::InvalidRecord)?;
        if self.max_bytes.is_some_and(|limit| next > limit) {
            return Err(ExportError::InvalidRecord);
        }
        if self.handle.is_none() {
            let parent = self
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            fs::create_dir_all(parent).map_err(|_| ExportError::Filesystem)?;
            self.handle = Some(if self.staged {
                LazyHandle::Staged(
                    tempfile::Builder::new()
                        .prefix(".kiaro-export-")
                        .tempfile_in(parent)
                        .map_err(|_| ExportError::Filesystem)?,
                )
            } else {
                LazyHandle::Direct(
                    crate::storage_file::no_follow_options()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(&self.path)
                        .map_err(|_| ExportError::Filesystem)?,
                )
            });
            self.finished = false;
        }
        self.handle
            .as_mut()
            .ok_or(ExportError::Filesystem)?
            .file()
            .write_all(data)
            .map_err(|_| ExportError::Filesystem)?;
        self.written = next;
        Ok(data.len())
    }
    pub fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        if self.handle.is_none() {
            self.write(&[])?;
        }
        let mut handle = self.handle.take().ok_or(ExportError::Filesystem)?;
        handle.file().flush().map_err(|_| ExportError::Filesystem)?;
        if let LazyHandle::Staged(file) = handle {
            file.as_file()
                .sync_all()
                .map_err(|_| ExportError::Filesystem)?;
            file.persist(&self.path)
                .map_err(|_| ExportError::Filesystem)?;
        }
        self.finished = true;
        Ok(())
    }
    pub fn close(&mut self) {
        self.handle = None;
        self.written = 0;
    }
}
