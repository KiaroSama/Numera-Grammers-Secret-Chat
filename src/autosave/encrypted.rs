use crate::{
    encrypted_store::{seal, unseal},
    error::{Error, Result},
    storage_file::{self, MAX_STORE_BYTES},
};
use aes_gcm::{
    Aes256Gcm, Key, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use zeroize::Zeroizing;

const MARKER: &str = ".encrypted-autosave";
const INDEX: &[u8; 16] = b"KSC-AUTOSAVE-V1\0";
const LOG: &[u8; 16] = b"KSC-AUTO-LOG-V1\0";
const LOG_V2: &[u8; 16] = b"KSC-AUTO-LOG-V2\0";
const PENDING: &[u8; 16] = b"KSC-AUTO-OWE-V1\0";
const V2_NONCE_LEN: usize = 12;
const V2_TAG_LEN: usize = 16;

struct LogTail {
    file_len: u64,
    next_index: u64,
    tail_hash: [u8; 32],
}

pub(super) struct EncryptedRecords {
    owner: String,
    pid: u32,
    key: Zeroizing<[u8; 32]>,
    lock: File,
    uncertain: AtomicBool,
    log_tails: Mutex<HashMap<PathBuf, LogTail>>,
}

impl Drop for EncryptedRecords {
    fn drop(&mut self) {
        if self.pid == std::process::id() {
            let _ = self.lock.unlock();
        }
    }
}

impl EncryptedRecords {
    pub(super) fn open(root: &Path, key: Zeroizing<[u8; 32]>, owner: String) -> Result<Self> {
        if owner.is_empty() || owner.len() > 1024 {
            return Err(Error::Authorization);
        }
        let path = root.join(MARKER);
        let lock = storage_file::lock_store(&path).map_err(|_| Error::Storage)?;
        let store = Self {
            owner,
            pid: std::process::id(),
            key,
            lock,
            uncertain: AtomicBool::new(false),
            log_tails: Mutex::new(HashMap::new()),
        };
        let raw =
            storage_file::read_private_store_with_limit(&path, 128).map_err(|_| Error::Storage)?;
        if let Some(raw) = raw {
            if !unseal(&raw, &store.key, INDEX, store.owner.as_bytes())?.is_empty() {
                return Err(Error::InvalidState);
            }
        } else {
            for entry in fs::read_dir(root).map_err(|_| Error::Storage)? {
                if entry.map_err(|_| Error::Storage)?.file_name() != ".encrypted-autosave.lock" {
                    return Err(Error::InvalidState);
                }
            }
            store.write(&path, INDEX, store.owner.as_bytes(), b"")?;
        }
        for entry in fs::read_dir(root).map_err(|_| Error::Storage)? {
            let entry = entry.map_err(|_| Error::Storage)?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
                continue;
            };
            if !entry.file_type().map_err(|_| Error::Storage)?.is_dir()
                || name != id.to_string().as_str()
            {
                return Err(Error::InvalidState);
            }
            let dir = entry.path();
            for plaintext in ["messages.jsonl", "pending.json"] {
                match fs::symlink_metadata(dir.join(plaintext)) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    _ => return Err(Error::InvalidState),
                }
            }
            store.read_log(&dir)?;
            store.read_pending(&dir)?;
        }
        Ok(store)
    }

    pub(super) fn refuse_plaintext(root: &Path) -> Result<()> {
        match fs::symlink_metadata(root.join(MARKER)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            _ => Err(Error::Storage),
        }
    }

    pub(super) fn matches_owner(&self, owner: &str) -> bool {
        use subtle::ConstantTimeEq;
        bool::from(self.owner.as_bytes().ct_eq(owner.as_bytes()))
    }

    pub(super) fn ensure_owner(&self) -> Result<()> {
        if self.pid != std::process::id() || self.uncertain.load(Ordering::Acquire) {
            return Err(Error::Storage);
        }
        Ok(())
    }

    fn binding(&self, dir: &Path) -> Result<Vec<u8>> {
        let id: i32 = dir
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.parse().ok())
            .ok_or(Error::InvalidState)?;
        Ok([self.owner.as_bytes(), &id.to_le_bytes()].concat())
    }

    fn read(&self, dir: &Path, file: &str, magic: &[u8; 16]) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.ensure_owner()?;
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            _ => return Err(Error::Storage),
        }
        let raw = storage_file::read_private_store(&dir.join(file)).map_err(|_| Error::Storage)?;
        raw.map(|raw| unseal(&raw, &self.key, magic, &self.binding(dir)?))
            .transpose()
    }

    fn write(&self, path: &Path, magic: &[u8; 16], aad: &[u8], plaintext: &[u8]) -> Result<()> {
        self.ensure_owner()?;
        let raw = seal(plaintext, &self.key, magic, aad, MAX_STORE_BYTES)?;
        storage_file::atomic_replace(path, &raw).map_err(|error| {
            if error.replaced {
                self.uncertain.store(true, Ordering::Release);
            }
            Error::Storage
        })
    }

    fn log_aad(binding: &[u8], record_index: u64, prev_hash: &[u8; 32]) -> Vec<u8> {
        let mut aad = Vec::with_capacity(16 + binding.len() + 8 + 32);
        aad.extend_from_slice(LOG_V2);
        aad.extend_from_slice(binding);
        aad.extend_from_slice(&record_index.to_le_bytes());
        aad.extend_from_slice(prev_hash);
        aad
    }

    fn next_chain_hash(prev_hash: &[u8; 32], record_index: u64, frame_body: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(prev_hash);
        hasher.update(record_index.to_le_bytes());
        hasher.update(frame_body);
        hasher.finalize().into()
    }

    fn seal_v2_frame(
        &self,
        binding: &[u8],
        record_index: u64,
        prev_hash: &[u8; 32],
        plaintext: &[u8],
    ) -> Result<(Vec<u8>, [u8; 32])> {
        let mut nonce = [0u8; V2_NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| Error::Storage)?;
        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*self.key));
        let aad = Self::log_aad(binding, record_index, prev_hash);
        let ciphertext = cipher
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Storage)?;
        let body_len = V2_NONCE_LEN
            .checked_add(ciphertext.len())
            .ok_or(Error::Capacity)?;
        let body_len_u32 = u32::try_from(body_len).map_err(|_| Error::Capacity)?;
        let mut frame = Vec::with_capacity(4 + body_len);
        frame.extend_from_slice(&body_len_u32.to_le_bytes());
        frame.extend_from_slice(&nonce);
        frame.extend_from_slice(&ciphertext);
        let hash = Self::next_chain_hash(prev_hash, record_index, &frame[4..]);
        Ok((frame, hash))
    }

    fn decode_v2_log(
        &self,
        binding: &[u8],
        raw: &[u8],
    ) -> Result<(Zeroizing<Vec<u8>>, u64, [u8; 32])> {
        if !raw.starts_with(LOG_V2) {
            return Err(Error::InvalidState);
        }
        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*self.key));
        let mut cursor = LOG_V2.len();
        let mut index = 0u64;
        let mut prev_hash = [0u8; 32];
        let mut out = Zeroizing::new(Vec::new());
        let mut aad = Vec::with_capacity(16 + binding.len() + 8 + 32);
        aad.extend_from_slice(LOG_V2);
        aad.extend_from_slice(binding);
        let aad_suffix_start = aad.len();
        aad.resize(aad_suffix_start + 8 + 32, 0);
        while cursor < raw.len() {
            let len_end = cursor.checked_add(4).ok_or(Error::InvalidState)?;
            let len_bytes: [u8; 4] = raw
                .get(cursor..len_end)
                .ok_or(Error::InvalidState)?
                .try_into()
                .map_err(|_| Error::InvalidState)?;
            let body_len =
                usize::try_from(u32::from_le_bytes(len_bytes)).map_err(|_| Error::InvalidState)?;
            if body_len < V2_NONCE_LEN + V2_TAG_LEN {
                return Err(Error::InvalidState);
            }
            let body_end = len_end.checked_add(body_len).ok_or(Error::InvalidState)?;
            let body = raw.get(len_end..body_end).ok_or(Error::InvalidState)?;
            let nonce_bytes: [u8; V2_NONCE_LEN] = body[..V2_NONCE_LEN]
                .try_into()
                .map_err(|_| Error::InvalidState)?;
            aad[aad_suffix_start..aad_suffix_start + 8].copy_from_slice(&index.to_le_bytes());
            aad[aad_suffix_start + 8..].copy_from_slice(&prev_hash);
            let plaintext = Zeroizing::new(
                cipher
                    .decrypt(
                        &Nonce::from(nonce_bytes),
                        Payload {
                            msg: &body[V2_NONCE_LEN..],
                            aad: &aad,
                        },
                    )
                    .map_err(|_| Error::Storage)?,
            );
            if out.len().saturating_add(plaintext.len()) > MAX_STORE_BYTES {
                return Err(Error::Capacity);
            }
            out.extend_from_slice(&plaintext);
            prev_hash = Self::next_chain_hash(&prev_hash, index, body);
            index = index.checked_add(1).ok_or(Error::Capacity)?;
            cursor = body_end;
        }
        Ok((out, index, prev_hash))
    }

    pub(super) fn invalidate_dir(&self, dir: &Path) {
        if let Ok(mut tails) = self.log_tails.lock() {
            tails.remove(&dir.join("messages.enc"));
        }
    }

    pub(super) fn read_log(&self, dir: &Path) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.ensure_owner()?;
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            _ => return Err(Error::Storage),
        }
        let path = dir.join("messages.enc");
        let Some(raw) = storage_file::read_private_store(&path).map_err(|_| Error::Storage)? else {
            return Ok(None);
        };
        let binding = self.binding(dir)?;
        if raw.starts_with(LOG_V2) {
            let (out, next_index, tail_hash) = self.decode_v2_log(&binding, &raw)?;
            if let Ok(mut tails) = self.log_tails.lock() {
                tails.insert(
                    path,
                    LogTail {
                        file_len: raw.len() as u64,
                        next_index,
                        tail_hash,
                    },
                );
            }
            Ok(Some(out))
        } else {
            Ok(Some(unseal(&raw, &self.key, LOG, &binding)?))
        }
    }

    pub(super) fn append(&self, dir: &Path, record: &serde_json::Value) -> Result<()> {
        self.ensure_owner()?;
        let path = dir.join("messages.enc");
        let binding = self.binding(dir)?;
        let mut line = Zeroizing::new(serde_json::to_vec(record).map_err(|_| Error::Storage)?);
        line.push(b'\n');

        let existing = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => Some(meta.len()),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            _ => return Err(Error::Storage),
        };

        // Check whether an existing file is legacy v1 (upgrade atomically once to v2).
        if let Some(len) = existing {
            let mut prefix = [0u8; 16];
            let mut probe = storage_file::open_regular_read(&path).map_err(|_| Error::Storage)?;
            let is_v2 = len >= 16 && probe.read_exact(&mut prefix).is_ok() && &prefix == LOG_V2;
            drop(probe);
            if !is_v2 {
                let mut combined = self
                    .read_log(dir)?
                    .unwrap_or_else(|| Zeroizing::new(Vec::new()));
                combined.extend_from_slice(&line);
                if combined.len() > MAX_STORE_BYTES {
                    return Err(Error::Capacity);
                }
                let (frame, tail_hash) = self.seal_v2_frame(&binding, 0, &[0u8; 32], &combined)?;
                let mut raw = Vec::with_capacity(LOG_V2.len() + frame.len());
                raw.extend_from_slice(LOG_V2);
                raw.extend_from_slice(&frame);
                if raw.len() > MAX_STORE_BYTES {
                    return Err(Error::Capacity);
                }
                storage_file::atomic_replace(&path, &raw).map_err(|error| {
                    if error.replaced {
                        self.uncertain.store(true, Ordering::Release);
                    }
                    Error::Storage
                })?;
                if let Ok(mut tails) = self.log_tails.lock() {
                    tails.insert(
                        path,
                        LogTail {
                            file_len: raw.len() as u64,
                            next_index: 1,
                            tail_hash,
                        },
                    );
                }
                return Ok(());
            }

            // O(1) append to existing v2 log; re-scan only if tail cache is missing or length drifted.
            let tail = {
                let cached = self
                    .log_tails
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(&path));
                match cached {
                    Some(t) if t.file_len == len => t,
                    _ => {
                        let raw = storage_file::read_private_store(&path)
                            .map_err(|_| Error::Storage)?
                            .ok_or(Error::Storage)?;
                        let (_, next_index, tail_hash) = self.decode_v2_log(&binding, &raw)?;
                        LogTail {
                            file_len: raw.len() as u64,
                            next_index,
                            tail_hash,
                        }
                    }
                }
            };
            let (frame, new_hash) =
                self.seal_v2_frame(&binding, tail.next_index, &tail.tail_hash, &line)?;
            let new_len = len.saturating_add(frame.len() as u64);
            if new_len > MAX_STORE_BYTES as u64 {
                return Err(Error::Capacity);
            }
            let mut options = storage_file::no_follow_options();
            options.read(true).write(true);
            let mut file = options.open(&path).map_err(|_| Error::Storage)?;
            let meta = file.metadata().map_err(|_| Error::Storage)?;
            if !meta.is_file() || meta.len() != len {
                return Err(Error::InvalidState);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(Error::Storage);
                }
            }
            file.seek(SeekFrom::End(0)).map_err(|_| Error::Storage)?;
            let write_res = file.write_all(&frame).and_then(|()| file.sync_all());
            if write_res.is_err() {
                if file.set_len(len).and_then(|()| file.sync_all()).is_err() {
                    self.uncertain.store(true, Ordering::Release);
                }
                return Err(Error::Storage);
            }
            if let Ok(mut tails) = self.log_tails.lock() {
                tails.insert(
                    path,
                    LogTail {
                        file_len: new_len,
                        next_index: tail.next_index + 1,
                        tail_hash: new_hash,
                    },
                );
            }
            return Ok(());
        }

        // Create fresh v2 log with header + record 0.
        let (frame, tail_hash) = self.seal_v2_frame(&binding, 0, &[0u8; 32], &line)?;
        let mut raw = Vec::with_capacity(LOG_V2.len() + frame.len());
        raw.extend_from_slice(LOG_V2);
        raw.extend_from_slice(&frame);
        if raw.len() > MAX_STORE_BYTES {
            return Err(Error::Capacity);
        }
        storage_file::atomic_replace(&path, &raw).map_err(|error| {
            if error.replaced {
                self.uncertain.store(true, Ordering::Release);
            }
            Error::Storage
        })?;
        if let Ok(mut tails) = self.log_tails.lock() {
            tails.insert(
                path,
                LogTail {
                    file_len: raw.len() as u64,
                    next_index: 1,
                    tail_hash,
                },
            );
        }
        Ok(())
    }

    pub(super) fn read_pending(&self, dir: &Path) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.read(dir, "pending.enc", PENDING)
    }

    pub(super) fn write_pending(&self, dir: &Path, bytes: &[u8]) -> Result<()> {
        self.write(
            &dir.join("pending.enc"),
            PENDING,
            &self.binding(dir)?,
            bytes,
        )
    }
}
