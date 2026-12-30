use super::{FileStorage, MAX_STORE_BYTES, State, Storage, decode_state};
use crate::{
    encrypted_store::{self, key_material, seal, unseal},
    error::{Error, Result},
    storage_file,
};
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use zeroize::Zeroizing;

const MAGIC: &[u8; 16] = b"KSC-MANAGER-V1\0\0";
const FILE_LIMIT: usize = MAX_STORE_BYTES as usize + encrypted_store::OVERHEAD;

/// An opt-in, authenticated snapshot for the full secret chat manager.
///
/// Use a private directory and a securely stored random key dedicated to this
/// store. The snapshot does not protect separately configured archives or
/// prevent replay of an older snapshot encrypted with the same key.
pub struct EncryptedFileStorage {
    path: PathBuf,
    lock: Option<File>,
    owner_pid: u32,
    key: Zeroizing<[u8; 32]>,
    poisoned: bool,
    cached: Mutex<Option<Option<State>>>,
}

impl EncryptedFileStorage {
    /// Open a new or existing file at an absolute path in an existing directory.
    /// Existing snapshots must authenticate before this call returns.
    pub fn open(path: PathBuf, key: [u8; 32]) -> Result<Self> {
        let store = Self::locked(&path, key_material(key)?)?;
        store.load()?;
        Ok(store)
    }

    fn locked(path: &Path, key: Zeroizing<[u8; 32]>) -> Result<Self> {
        let path = storage_file::absolute_store_path(path).map_err(|_| Error::Storage)?;
        let lock = storage_file::lock_store(&path).map_err(|_| Error::Storage)?;
        Ok(Self {
            path,
            lock: Some(lock),
            owner_pid: std::process::id(),
            key,
            poisoned: false,
            cached: Mutex::new(None),
        })
    }

    /// The resolved snapshot path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn release_lock(&mut self) -> Result<()> {
        if self.owner_pid != std::process::id() {
            return Err(Error::Storage);
        }
        if let Ok(mut cached) = self.cached.lock() {
            *cached = None;
        }
        if let Some(lock) = &self.lock {
            lock.unlock().map_err(|_| Error::Storage)?;
        }
        self.lock.take();
        Ok(())
    }

    fn ensure_owner(&self) -> Result<()> {
        if self.poisoned || self.lock.is_none() || self.owner_pid != std::process::id() {
            return Err(Error::Storage);
        }
        Ok(())
    }

    fn encode(&self, state: &State) -> Result<Vec<u8>> {
        state.validate()?;
        let plaintext = Zeroizing::new(serde_json::to_vec(state).map_err(|_| Error::Storage)?);
        seal(&plaintext, &self.key, MAGIC, b"", FILE_LIMIT)
    }
}

impl Drop for EncryptedFileStorage {
    fn drop(&mut self) {
        let _ = self.release_lock();
    }
}

impl Storage for EncryptedFileStorage {
    fn suspend_storage(&mut self) -> Result<()> {
        self.release_lock()
    }

    fn resume_storage(&mut self) -> Result<Option<State>> {
        if self.poisoned || self.owner_pid != std::process::id() {
            return Err(Error::Storage);
        }
        if self.lock.is_none() {
            self.lock = Some(storage_file::lock_store(&self.path).map_err(|_| Error::Storage)?);
            if let Ok(mut cached) = self.cached.lock() {
                *cached = None;
            }
        }
        let state = self.load();
        if state.is_err() {
            self.release_lock()?;
        }
        state
    }

    fn load(&self) -> Result<Option<State>> {
        self.ensure_owner()?;
        if let Ok(cached) = self.cached.lock()
            && let Some(state) = cached.as_ref()
        {
            return Ok(state.clone());
        }
        let Some(raw) = storage_file::read_private_store_with_limit(&self.path, FILE_LIMIT)
            .map_err(|_| Error::Storage)?
        else {
            if let Ok(mut cached) = self.cached.lock() {
                *cached = Some(None);
            }
            return Ok(None);
        };
        let plaintext = unseal(&raw, &self.key, MAGIC, b"")?;
        let state = decode_state(&plaintext)?;
        state.validate_restored()?;
        if let Ok(mut cached) = self.cached.lock() {
            *cached = Some(Some(state.clone()));
        }
        Ok(Some(state))
    }

    fn commit(&mut self, state: &State) -> Result<()> {
        self.ensure_owner()?;
        let ciphertext = self.encode(state)?;
        if let Ok(mut cached) = self.cached.lock() {
            *cached = None;
        }
        storage_file::atomic_replace_with_limit(&self.path, &ciphertext, FILE_LIMIT).map_err(
            |failure| {
                self.poisoned = failure.replaced;
                Error::Storage
            },
        )?;
        if let Ok(mut cached) = self.cached.lock() {
            *cached = Some(Some(state.clone()));
        }
        Ok(())
    }
}

/// Convert an offline plaintext snapshot to a new encrypted snapshot.
///
/// Both paths must be absolute. The source is locked and left unchanged. The
/// destination must not exist. The result is the number of chats copied.
/// Migrate only while the manager is stopped. This does not migrate archives.
pub fn migrate_plaintext_to_encrypted(
    source: &Path,
    destination: &Path,
    key: [u8; 32],
) -> Result<usize> {
    let key = key_material(key)?;
    let source = storage_file::absolute_store_path(source).map_err(|_| Error::Storage)?;
    let destination = storage_file::absolute_store_path(destination).map_err(|_| Error::Storage)?;
    let source = FileStorage::open(&source)?;
    let store = EncryptedFileStorage::locked(&destination, key)?;
    match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        _ => return Err(Error::Storage),
    }
    let state = source.load()?.ok_or(Error::InvalidState)?;
    let ciphertext = store.encode(&state)?;
    let parent = destination.parent().ok_or(Error::Storage)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".ksc-migration-")
        .tempfile_in(parent)
        .map_err(|_| Error::Storage)?;
    temporary
        .write_all(&ciphertext)
        .map_err(|_| Error::Storage)?;
    temporary.as_file().sync_all().map_err(|_| Error::Storage)?;
    temporary
        .persist_noclobber(&destination)
        .map_err(|_| Error::Storage)?;
    storage_file::sync_parent(&destination).map_err(|_| Error::Storage)?;
    Ok(state.chats.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_store_refuses_operations_from_another_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.bin");
        let state = State::empty("11".repeat(32)).unwrap();
        let mut store = EncryptedFileStorage::open(path.clone(), [2; 32]).unwrap();
        store.commit(&state).unwrap();
        let prior = fs::read(&path).unwrap();
        store.owner_pid ^= 1;
        assert!(store.load().is_err());
        assert!(store.commit(&state).is_err());
        assert!(store.suspend_storage().is_err());
        assert!(store.resume_storage().is_err());
        assert_eq!(fs::read(path).unwrap(), prior);
    }
}
