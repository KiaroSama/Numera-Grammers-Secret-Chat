//! File encryption is independent of the chat's shared key. Telegram's file-key
//! fingerprint is a key-binding check, not an integrity tag for file contents.
use crate::{
    aes_ige::{IgeDecryptor, IgeEncryptor},
    crypto::random_bytes,
    error::{Error, Result},
};
use md5::{Digest, Md5};
use std::io::{Read, Write};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};
/// One-time 256-bit AES-IGE key and IV for a secret-chat attachment, zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct FileKey {
    key: [u8; 32],
    iv: [u8; 32],
}
impl FileKey {
    pub fn generate() -> Result<Self> {
        Ok(Self {
            key: random_bytes()?,
            iv: random_bytes()?,
        })
    }
    pub fn new(key: &[u8], iv: &[u8]) -> Result<Self> {
        Ok(Self {
            key: key.try_into().map_err(|_| Error::Media)?,
            iv: iv.try_into().map_err(|_| Error::Media)?,
        })
    }
    pub fn key(&self) -> &[u8; 32] {
        &self.key
    }
    pub fn iv(&self) -> &[u8; 32] {
        &self.iv
    }
    pub fn fingerprint(&self) -> i32 {
        let mut hash = Md5::new();
        hash.update(self.key);
        hash.update(self.iv);
        let hash = hash.finalize();
        i32::from_le_bytes([
            hash[0] ^ hash[4],
            hash[1] ^ hash[5],
            hash[2] ^ hash[6],
            hash[3] ^ hash[7],
        ])
    }
    pub fn verify(&self, claimed: i32) -> Result<()> {
        use subtle::ConstantTimeEq;
        if !bool::from(
            self.fingerprint()
                .to_le_bytes()
                .ct_eq(&claimed.to_le_bytes()),
        ) {
            return Err(Error::Fingerprint);
        }
        Ok(())
    }
}
pub fn encrypted_size(size: u64) -> Result<u64> {
    size.checked_add(15)
        .map(|n| n / 16 * 16)
        .ok_or(Error::Media)
}
/// Encrypt exactly `size` bytes from the current stream position. Extra bytes
/// indicate a changing or incorrectly declared source and are refused.
pub fn encrypt_file(
    source: &mut impl Read,
    destination: &mut impl Write,
    size: u64,
    key: &FileKey,
) -> Result<()> {
    let mut cipher = IgeEncryptor::new(&key.key, &key.iv);
    let mut left = size;
    let initial = (left.min(512 * 1024) as usize).div_ceil(16) * 16;
    let mut block = Zeroizing::new(vec![0u8; initial]);
    while left > 0 {
        let count = left.min(512 * 1024) as usize;
        let padded = count.div_ceil(16) * 16;
        let chunk = &mut block[..padded];
        source
            .read_exact(&mut chunk[..count])
            .map_err(|_| Error::Media)?;
        if padded > count {
            getrandom::fill(&mut chunk[count..]).map_err(|_| Error::Randomness)?;
        }
        cipher.encrypt_in_place(chunk);
        destination.write_all(chunk).map_err(|_| Error::Storage)?;
        left -= count as u64;
    }
    let mut extra = [0; 1];
    if source.read(&mut extra).map_err(|_| Error::Media)? != 0 {
        return Err(Error::Media);
    }
    Ok(())
}
/// Decrypt into a caller-owned sink. Use `save_file` when the destination must
/// remain unchanged on any truncated, extended or failed input.
pub fn decrypt_file(
    source: &mut impl Read,
    destination: &mut impl Write,
    size: u64,
    key: &FileKey,
) -> Result<()> {
    let mut cipher = IgeDecryptor::new(&key.key, &key.iv);
    let mut left = encrypted_size(size)?;
    let mut remaining = size;
    let initial = left.min(512 * 1024) as usize;
    let mut block = Zeroizing::new(vec![0u8; initial]);
    while left > 0 {
        let count = left.min(512 * 1024) as usize;
        let chunk = &mut block[..count];
        source.read_exact(chunk).map_err(|_| Error::Media)?;
        cipher.decrypt_in_place(chunk);
        let plain = (remaining.min(count as u64)) as usize;
        destination
            .write_all(&chunk[..plain])
            .map_err(|_| Error::Storage)?;
        left -= count as u64;
        remaining -= plain as u64;
    }
    let mut extra = [0; 1];
    if source.read(&mut extra).map_err(|_| Error::Media)? != 0 {
        return Err(Error::Media);
    }
    Ok(())
}
/// Decrypt a ciphertext buffer in place, validating exact padded length,
/// zeroizing trailing random padding, and truncating to `size`.
pub fn decrypt_in_place(buffer: &mut Vec<u8>, size: u64, key: &FileKey) -> Result<()> {
    let expected = usize::try_from(encrypted_size(size)?).map_err(|_| Error::Capacity)?;
    let plain = usize::try_from(size).map_err(|_| Error::Capacity)?;
    if buffer.len() != expected {
        return Err(Error::Media);
    }
    if !buffer.is_empty() {
        IgeDecryptor::new(&key.key, &key.iv).decrypt_in_place(buffer);
    }
    if plain < buffer.len() {
        buffer[plain..].zeroize();
        buffer.truncate(plain);
    }
    Ok(())
}
/// Single-pass streaming AES-IGE decryptor writing directly to an atomic temp file.
/// Dropping without calling [`Self::finish`] automatically removes the temp file.
pub(crate) struct StreamingDecryptSaver {
    cipher: IgeDecryptor,
    remaining_encrypted: u64,
    remaining_plain: u64,
    plain_buf: zeroize::Zeroizing<Vec<u8>>,
    absolute: std::path::PathBuf,
    #[cfg(unix)]
    parent: std::path::PathBuf,
    temporary: crate::temporary::OwnedTemporary,
}

impl StreamingDecryptSaver {
    pub(crate) fn create(
        path: &std::path::Path,
        size: u64,
        key: &FileKey,
        claimed: i32,
    ) -> Result<Self> {
        key.verify(claimed)?;
        let expected = encrypted_size(size)?;
        let absolute = std::path::absolute(path).map_err(|_| Error::Storage)?;
        let parent = absolute.parent().ok_or(Error::Storage)?.to_owned();
        std::fs::create_dir_all(&parent).map_err(|_| Error::Storage)?;
        crate::temporary::cleanup(&parent, ".secret-chat-file-");
        let temporary = crate::temporary::create(&parent, ".secret-chat-file-")?;
        Ok(Self {
            cipher: IgeDecryptor::new(&key.key, &key.iv),
            remaining_encrypted: expected,
            remaining_plain: size,
            plain_buf: zeroize::Zeroizing::new(Vec::with_capacity(size.min(512 * 1024) as usize)),
            absolute,
            #[cfg(unix)]
            parent,
            temporary,
        })
    }

    fn flush_plain_buf(&mut self) -> Result<()> {
        if self.plain_buf.is_empty() {
            return Ok(());
        }
        let written = self.temporary.write_all(&self.plain_buf);
        self.plain_buf.zeroize();
        written.map_err(|_| Error::Storage)
    }

    pub(crate) fn write_encrypted_chunk(&mut self, chunk: &mut [u8]) -> Result<()> {
        const BUF_CAP: usize = 512 * 1024;
        if !chunk.len().is_multiple_of(16) || (chunk.len() as u64) > self.remaining_encrypted {
            return Err(Error::Media);
        }
        if !chunk.is_empty() {
            self.cipher.decrypt_in_place(chunk);
            let plain = (self.remaining_plain.min(chunk.len() as u64)) as usize;
            let written = if self.plain_buf.is_empty() && plain >= BUF_CAP {
                self.temporary.write_all(&chunk[..plain])
            } else {
                if self.plain_buf.len().saturating_add(plain) > BUF_CAP
                    && let Err(err) = self.flush_plain_buf()
                {
                    chunk.zeroize();
                    return Err(err);
                }
                if plain >= BUF_CAP {
                    self.temporary.write_all(&chunk[..plain])
                } else {
                    self.plain_buf.extend_from_slice(&chunk[..plain]);
                    Ok(())
                }
            };
            chunk.zeroize();
            written.map_err(|_| Error::Storage)?;
            self.remaining_encrypted -= chunk.len() as u64;
            self.remaining_plain -= plain as u64;
        }
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        before_persist: impl FnOnce() -> Result<()>,
    ) -> Result<std::path::PathBuf> {
        if self.remaining_encrypted != 0 || self.remaining_plain != 0 {
            return Err(Error::Media);
        }
        self.flush_plain_buf()?;
        self.temporary
            .as_file()
            .sync_all()
            .map_err(|_| Error::Storage)?;
        before_persist()?;
        self.temporary
            .persist(&self.absolute)
            .map_err(|_| Error::Storage)?;
        #[cfg(unix)]
        std::fs::File::open(&self.parent)
            .and_then(|f| f.sync_all())
            .map_err(|_| Error::Storage)?;
        Ok(self.absolute)
    }
}

pub fn save_file(
    source: &mut impl Read,
    path: &std::path::Path,
    size: u64,
    key: &FileKey,
    claimed: i32,
) -> Result<()> {
    save_file_if(source, path, size, key, claimed, || Ok(()))
}
pub(crate) fn save_file_if(
    source: &mut impl Read,
    path: &std::path::Path,
    size: u64,
    key: &FileKey,
    claimed: i32,
    before_persist: impl FnOnce() -> Result<()>,
) -> Result<()> {
    save_file_with_guard(
        source,
        path,
        size,
        key,
        claimed,
        std::fs::File::sync_all,
        before_persist,
    )
}
#[cfg(test)]
fn save_file_with_sync(
    source: &mut impl Read,
    path: &std::path::Path,
    size: u64,
    key: &FileKey,
    claimed: i32,
    sync: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
) -> Result<()> {
    save_file_with_guard(source, path, size, key, claimed, sync, || Ok(()))
}
fn save_file_with_guard(
    source: &mut impl Read,
    path: &std::path::Path,
    size: u64,
    key: &FileKey,
    claimed: i32,
    sync: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
    before_persist: impl FnOnce() -> Result<()>,
) -> Result<()> {
    key.verify(claimed)?;
    let absolute = std::path::absolute(path).map_err(|_| Error::Storage)?;
    let parent = absolute.parent().ok_or(Error::Storage)?;
    crate::temporary::cleanup(parent, ".secret-chat-file-");
    let mut temporary = crate::temporary::create(parent, ".secret-chat-file-")?;
    decrypt_file(source, &mut temporary, size, key)?;
    sync(temporary.as_file()).map_err(|_| Error::Storage)?;
    before_persist()?;
    temporary.persist(&absolute).map_err(|_| Error::Storage)?;
    #[cfg(unix)]
    std::fs::File::open(parent)
        .and_then(|f| f.sync_all())
        .map_err(|_| Error::Storage)?;
    Ok(())
}

#[cfg(test)]
mod primitive_tests {
    use super::*;
    #[test]
    #[allow(clippy::unwrap_used)]
    fn interrupted_media_save_leaves_no_temp_file() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("out.bin");
        let key = FileKey::generate().unwrap();
        let data = b"secret bytes";
        let mut encrypted = Vec::new();
        encrypt_file(&mut &data[..], &mut encrypted, data.len() as u64, &key).unwrap();
        let mut reached = false;
        let failure = save_file_with_sync(
            &mut &encrypted[..],
            &target,
            data.len() as u64,
            &key,
            key.fingerprint(),
            |file| {
                reached = true;
                assert_eq!(file.metadata()?.len(), data.len() as u64);
                Err(std::io::Error::other("synthetic fsync failure"))
            },
        );
        assert!(reached, "actual decrypted staging bytes must reach fsync");
        assert!(matches!(failure, Err(Error::Storage)));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        std::fs::write(&target, b"existing destination").unwrap();
        let refusal = save_file_if(
            &mut &encrypted[..],
            &target,
            data.len() as u64,
            &key,
            key.fingerprint(),
            || Err(Error::NotRunning),
        );
        assert_eq!(refusal, Err(Error::NotRunning));
        assert_eq!(std::fs::read(&target).unwrap(), b"existing destination");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn encrypt_decrypt_and_stream_roundtrip() {
        use std::io::Cursor;
        let key = FileKey::generate().unwrap();
        let data = vec![0x5Au8; 8 * 1024 * 1024 + 7];
        let mut encrypted = Vec::with_capacity(data.len() + 16);
        encrypt_file(
            &mut Cursor::new(&data),
            &mut encrypted,
            data.len() as u64,
            &key,
        )
        .unwrap();
        let mut decrypted = Vec::with_capacity(data.len());
        decrypt_file(
            &mut Cursor::new(&encrypted),
            &mut decrypted,
            data.len() as u64,
            &key,
        )
        .unwrap();
        assert_eq!(decrypted, data);
        let mut reader = crate::media::EncryptingReader::new_with_padding(
            Cursor::new(&data),
            data.len() as u64,
            key.clone(),
            vec![0x11; 9],
        )
        .unwrap();
        let mut streamed = Vec::with_capacity(encrypted.len());
        reader.read_to_end(&mut streamed).unwrap();
        assert_eq!(streamed.len(), encrypted.len());
        let mut streamed_plain = Vec::with_capacity(data.len());
        decrypt_file(
            &mut Cursor::new(&streamed),
            &mut streamed_plain,
            data.len() as u64,
            &key,
        )
        .unwrap();
        assert_eq!(streamed_plain, data);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn bench_decrypt_in_memory_16mib() {
        let key = FileKey::generate().unwrap();
        let size = 1024 * 1024;
        let data = vec![0x5Au8; size];
        let mut encrypted = Vec::with_capacity(size + 16);
        encrypt_file(
            &mut std::io::Cursor::new(&data),
            &mut encrypted,
            size as u64,
            &key,
        )
        .unwrap();
        let mut total_checksum = 0u8;
        for _ in 0..2 {
            let mut buffer = Zeroizing::new(encrypted.clone());
            decrypt_in_place(&mut buffer, size as u64, &key).unwrap();
            assert_eq!(&buffer[..size], data.as_slice());
            total_checksum ^= buffer[0] ^ buffer[size - 1];
        }
        let _ = total_checksum;
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn streaming_decrypt_saver_roundtrip_and_failure_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("streamed.bin");
        let key = FileKey::generate().unwrap();
        let data: Vec<u8> = (0..(128 * 1024 + 9)).map(|i| (i % 251) as u8).collect();
        let mut encrypted = Vec::new();
        encrypt_file(
            &mut std::io::Cursor::new(&data),
            &mut encrypted,
            data.len() as u64,
            &key,
        )
        .unwrap();

        // Wrong fingerprint rejected upfront.
        assert!(matches!(
            StreamingDecryptSaver::create(&target, data.len() as u64, &key, key.fingerprint() ^ 1),
            Err(Error::Fingerprint)
        ));

        // Chunked single-pass decrypt succeeds and matches exact bytes.
        let mut saver =
            StreamingDecryptSaver::create(&target, data.len() as u64, &key, key.fingerprint())
                .unwrap();
        for chunk in encrypted.chunks_mut(64 * 1024) {
            saver.write_encrypted_chunk(chunk).unwrap();
        }
        saver.finish(|| Ok(())).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), data);

        // Truncated finish leaves no leftover temp file and preserves target.
        let missing = dir.path().join("truncated.bin");
        let mut saver =
            StreamingDecryptSaver::create(&missing, data.len() as u64, &key, key.fingerprint())
                .unwrap();
        let mut first = encrypted[..64 * 1024].to_vec();
        saver.write_encrypted_chunk(&mut first).unwrap();
        assert!(matches!(saver.finish(|| Ok(())), Err(Error::Media)));
        assert!(!missing.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // Over-length encrypted chunk and cancelled finish guard both reject cleanly.
        let over = dir.path().join("over.bin");
        let mut saver =
            StreamingDecryptSaver::create(&over, data.len() as u64, &key, key.fingerprint())
                .unwrap();
        let mut too_big = vec![0u8; encrypted.len() + 16];
        assert!(matches!(
            saver.write_encrypted_chunk(&mut too_big),
            Err(Error::Media)
        ));
        drop(saver);
        assert!(!over.exists());

        let cancelled = dir.path().join("cancelled.bin");
        let mut saver =
            StreamingDecryptSaver::create(&cancelled, data.len() as u64, &key, key.fingerprint())
                .unwrap();
        let mut copy = encrypted.clone();
        saver.write_encrypted_chunk(&mut copy).unwrap();
        assert!(matches!(
            saver.finish(|| Err(Error::ManagerStopping)),
            Err(Error::ManagerStopping)
        ));
        assert!(!cancelled.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
