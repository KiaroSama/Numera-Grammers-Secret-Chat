//! Telegram secret-file encryption, forwarding references, and local downloads.

use std::{
    fs::{self, OpenOptions},
    io::{self, Cursor, Read, Seek, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

use crate::aes_ige::{IgeDecryptor, IgeEncryptor};
use grammers_tl_types as tl;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::{ZeroizeOnDrop, Zeroizing};

use crate::{errors::SecretChatError, public_api::CAPTIONLESS_KINDS, storage_file::sync_parent};

const BLOCK: usize = 16;
const CHUNK: usize = 64 * 1024;
// Match the ciphertext limit enforced by the current Telegram transport.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretMediaKind {
    Photo,
    Video,
    Document,
    Audio,
    VoiceNote,
    VideoNote,
    Sticker,
    #[serde(alias = "animation")]
    Gif,
}

impl SecretMediaKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Video => "video",
            Self::Document => "document",
            Self::Audio => "audio",
            Self::VoiceNote => "voice_note",
            Self::VideoNote => "video_note",
            Self::Sticker => "sticker",
            Self::Gif => "gif",
        }
    }

    pub fn allows_caption(self) -> bool {
        !CAPTIONLESS_KINDS.contains(&self.as_str())
    }
}

impl FromStr for SecretMediaKind {
    type Err = SecretChatError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "photo" => Ok(Self::Photo),
            "video" => Ok(Self::Video),
            "document" => Ok(Self::Document),
            "audio" => Ok(Self::Audio),
            "voice_note" => Ok(Self::VoiceNote),
            "video_note" => Ok(Self::VideoNote),
            "sticker" => Ok(Self::Sticker),
            "gif" | "animation" => Ok(Self::Gif),
            _ => Err(parameter("unrecognized secret media kind")),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaMetadata {
    pub file_name: Option<String>,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<u32>,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub waveform: Option<Vec<u8>>,
    pub sticker_alt: Option<String>,
    pub thumb_bytes: Option<Vec<u8>>,
}

#[derive(Clone, ZeroizeOnDrop)]
pub struct EncryptedMediaKey {
    pub key: [u8; 32],
    pub iv: [u8; 32],
    pub fingerprint: i32,
}

impl std::fmt::Debug for EncryptedMediaKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedMediaKey").finish_non_exhaustive()
    }
}

impl EncryptedMediaKey {
    fn generate() -> Result<Self, SecretChatError> {
        let key = random_32()?;
        let iv = random_32()?;
        let fingerprint = compute_file_key_fingerprint(&key, &iv);
        Ok(Self {
            key: *key,
            iv: *iv,
            fingerprint,
        })
    }

    fn verify(&self) -> Result<(), SecretChatError> {
        let actual = compute_file_key_fingerprint(&self.key, &self.iv);
        if bool::from(actual.to_le_bytes().ct_eq(&self.fingerprint.to_le_bytes())) {
            Ok(())
        } else {
            Err(message_rejected("encrypted media key fingerprint mismatch"))
        }
    }
}

/// RFC 1321 MD5. Use only for interoperable legacy fingerprints, not for integrity.
pub fn md5_digest(input: &[u8]) -> [u8; 16] {
    Md5::digest(input).into()
}

/// Telegram's secret-file fingerprint is the XOR of the first two little-endian
/// words of MD5(key || iv). It binds only the key and IV, never the file bytes.
pub fn compute_file_key_fingerprint(key: &[u8; 32], iv: &[u8; 32]) -> i32 {
    crate::files::FileKey::new(key, iv).map_or_else(|_| unreachable!(), |key| key.fingerprint())
}

pub fn encrypt_media_payload(
    plaintext: &[u8],
) -> Result<(Vec<u8>, EncryptedMediaKey), SecretChatError> {
    let padded = usize::try_from(padded_size(plaintext.len() as u64)?)
        .map_err(|_| parameter("media payload too large"))?;
    let mut ciphertext = Vec::new();
    ciphertext
        .try_reserve_exact(padded)
        .map_err(|_| parameter("media payload too large"))?;
    let material = encrypt_media_stream(
        &mut Cursor::new(plaintext),
        &mut ciphertext,
        plaintext.len() as u64,
    )?;
    Ok((ciphertext, material))
}

/// Checks the key fingerprint and exact padded size before decrypting. Telegram
/// uses random padding and no file authentication tag, so ciphertext changes of
/// the same length cannot be detected by this operation.
pub fn decrypt_media_payload(
    ciphertext: &[u8],
    expected_size: usize,
    key: &EncryptedMediaKey,
) -> Result<Vec<u8>, SecretChatError> {
    validate_ciphertext(ciphertext.len() as u64, expected_size as u64, key)?;
    let mut plaintext = Vec::new();
    plaintext
        .try_reserve_exact(expected_size)
        .map_err(|_| parameter("media payload too large"))?;
    decrypt_media_stream(
        &mut Cursor::new(ciphertext),
        &mut plaintext,
        ciphertext.len() as u64,
        expected_size as u64,
        key,
    )?;
    Ok(plaintext)
}

/// Encrypts one exact-length source using bounded buffers and fresh OS entropy.
/// On any error the caller must discard the destination, which may be partial.
pub fn encrypt_media_stream(
    source: &mut impl Read,
    destination: &mut impl Write,
    plaintext_size: u64,
) -> Result<EncryptedMediaKey, SecretChatError> {
    padded_size(plaintext_size)?;
    let key = EncryptedMediaKey::generate()?;
    transform(source, destination, plaintext_size, &key, true)?;
    Ok(key)
}

/// Decrypts a Telegram file in bounded chunks. Pass its authenticated message's
/// plaintext size. On any error discard the destination, which may be partial.
pub fn decrypt_media_stream(
    source: &mut impl Read,
    destination: &mut impl Write,
    ciphertext_size: u64,
    expected_size: u64,
    key: &EncryptedMediaKey,
) -> Result<(), SecretChatError> {
    validate_ciphertext(ciphertext_size, expected_size, key)?;
    transform(source, destination, expected_size, key, false)
}

fn padded_size(size: u64) -> Result<u64, SecretChatError> {
    size.checked_add((BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64)
        .ok_or_else(|| parameter("media payload too large"))
}

fn validate_ciphertext(
    size: u64,
    expected_size: u64,
    key: &EncryptedMediaKey,
) -> Result<(), SecretChatError> {
    key.verify()?;
    if size < expected_size
        || !size.is_multiple_of(BLOCK as u64)
        || size - expected_size >= BLOCK as u64
    {
        return Err(message_rejected(
            "invalid encrypted media length or padding size",
        ));
    }
    Ok(())
}

fn transform(
    source: &mut impl Read,
    destination: &mut impl Write,
    plaintext_size: u64,
    key: &EncryptedMediaKey,
    encrypt: bool,
) -> Result<(), SecretChatError> {
    let mut remaining = plaintext_size;
    let mut encryptor = encrypt.then(|| IgeEncryptor::new(&key.key, &key.iv));
    let mut decryptor = (!encrypt).then(|| IgeDecryptor::new(&key.key, &key.iv));
    let mut buffer = Zeroizing::new(vec![
        0;
        (padded_size(remaining)?).min(CHUNK as u64) as usize
    ]);
    while remaining != 0 {
        let count = remaining.min(CHUNK as u64) as usize;
        let aligned = count.div_ceil(BLOCK) * BLOCK;
        let piece = &mut buffer[..aligned];
        let read = if encrypt { count } else { aligned };
        source
            .read_exact(&mut piece[..read])
            .map_err(|_| message_rejected("could not read complete media payload"))?;
        if let Some(cipher) = &mut encryptor {
            random_fill(&mut piece[count..])?;
            cipher.encrypt_in_place(piece);
        } else if let Some(cipher) = &mut decryptor {
            cipher.decrypt_in_place(piece);
        }
        let write = if encrypt { aligned } else { count };
        destination
            .write_all(&piece[..write])
            .map_err(|_| parameter("could not write media payload"))?;
        remaining -= count as u64;
    }
    if source
        .read(&mut [0])
        .map_err(|_| message_rejected("could not check media source length"))?
        != 0
    {
        return Err(message_rejected("media source exceeds its declared length"));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct ForwardMediaReference {
    pub kind: SecretMediaKind,
    pub metadata: MediaMetadata,
    pub file_id: i64,
    pub access_hash: i64,
    pub dc_id: i32,
    pub size_bytes: u64,
    pub key: EncryptedMediaKey,
}

#[derive(Clone, Debug)]
pub struct MediaAttachmentDescriptor {
    pub kind: SecretMediaKind,
    pub metadata: MediaMetadata,
    pub file_id: i64,
    pub access_hash: i64,
    pub dc_id: i32,
    pub size_bytes: u64,
    pub key: EncryptedMediaKey,
    pub caption: Option<String>,
}

impl MediaAttachmentDescriptor {
    /// Reuse this handle with `messages.sendEncryptedFile` without uploading.
    pub fn server_handle(&self) -> tl::enums::InputEncryptedFile {
        tl::types::InputEncryptedFile {
            id: self.file_id,
            access_hash: self.access_hash,
        }
        .into()
    }
}

pub fn build_forward_media_descriptor(
    original: &ForwardMediaReference,
    new_caption: Option<String>,
) -> Result<MediaAttachmentDescriptor, SecretChatError> {
    original.key.verify()?;
    if original.file_id == 0 || original.dc_id <= 0 {
        return Err(parameter("invalid encrypted file location"));
    }
    if original.size_bytes == 0 || padded_size(original.size_bytes)? > MAX_FILE_BYTES {
        return Err(parameter("invalid encrypted media size"));
    }
    let caption = new_caption.filter(|text| !text.is_empty());
    if caption.is_some() && !original.kind.allows_caption() {
        return Err(parameter("this secret media kind does not allow captions"));
    }
    Ok(MediaAttachmentDescriptor {
        kind: original.kind,
        metadata: original.metadata.clone(),
        file_id: original.file_id,
        access_hash: original.access_hash,
        dc_id: original.dc_id,
        size_bytes: original.size_bytes,
        key: original.key.clone(),
        caption,
    })
}

/// Classifies Ogg Opus without music metadata. An incomplete header is not voice.
pub fn detect_voice_note(bytes: &[u8], mime_type: &str) -> bool {
    let mime = mime_type.split(';').next().unwrap_or_default().trim();
    if !["audio/ogg", "audio/opus", "audio/x-opus", "application/ogg"]
        .iter()
        .any(|kind| mime.eq_ignore_ascii_case(kind))
    {
        return false;
    }
    if !complete_opus_header(bytes) {
        return false;
    }
    crate::ogg::looks_like_voice(&bytes[..bytes.len().min(CHUNK)]) == Some(true)
}

fn complete_opus_header(bytes: &[u8]) -> bool {
    let Some(&segments) = bytes.get(26) else {
        return false;
    };
    let start = 27 + usize::from(segments);
    let Some(lacing) = bytes.get(27..start) else {
        return false;
    };
    // RFC 7845 requires the complete identification packet alone on its first
    // page. Follow its lacing boundary, not bytes from the following packet.
    let Some((&last, previous)) = lacing.split_last() else {
        return false;
    };
    if last == 255 || previous.iter().any(|&size| size != 255) {
        return false;
    }
    let length: usize = lacing.iter().map(|&size| usize::from(size)).sum();
    let Some(header) = bytes.get(start..start + length) else {
        return false;
    };
    if header.len() < 19 || !header.starts_with(b"OpusHead") || header[8] > 15 || header[9] == 0 {
        return false;
    }
    let channels = usize::from(header[9]);
    if header[18] == 0 {
        return channels <= 2;
    }
    if header[18] == 1 && channels > 8 {
        return false;
    }
    let Some(mapping) = header.get(19..21 + channels) else {
        return false;
    };
    let streams = u16::from(mapping[0]);
    let coupled = u16::from(mapping[1]);
    streams != 0
        && coupled <= streams
        && streams + coupled <= 255
        && mapping[2..]
            .iter()
            .all(|&index| index == 255 || u16::from(index) < streams + coupled)
}

pub fn save_media_atomic(
    dest_dir: &Path,
    suggested_name: &str,
    plaintext: &[u8],
    max_bytes: usize,
) -> Result<PathBuf, SecretChatError> {
    if !safe_filename(suggested_name) {
        return Err(parameter("unsafe media filename"));
    }
    if plaintext.len() > max_bytes {
        return Err(parameter("media exceeds the configured size limit"));
    }
    write_media_atomic(dest_dir, suggested_name, |file| file.write_all(plaintext))
        .map_err(|_| parameter("could not save media atomically"))
}

pub(crate) fn safe_filename(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.chars().any(|ch| {
            ch.is_control()
                || is_bidi_or_del(ch)
                || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(crate) fn is_bidi_or_del(ch: char) -> bool {
    matches!(
        ch,
        '\u{007f}' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "CONIN$"
            | "CONOUT$"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) || matches!(stem, "COM¹" | "COM²" | "COM³" | "LPT¹" | "LPT²" | "LPT³")
}

pub(crate) fn write_media_atomic(
    dest_dir: &Path,
    name: &str,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<PathBuf> {
    publish_media_with(dest_dir, name, write, |source, dest| {
        fs::hard_link(source, dest)
    })
}

fn publish_media_with(
    dest_dir: &Path,
    name: &str,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| io::Error::from(io::ErrorKind::Other))?;
    let temporary = dest_dir.join(format!(".media-{}.tmp", hex::encode(random)));
    struct TempGuard<'a> {
        path: &'a Path,
        armed: bool,
    }
    impl Drop for TempGuard<'_> {
        fn drop(&mut self) {
            if self.armed {
                let _ = fs::remove_file(self.path);
            }
        }
    }
    let mut temp_guard = TempGuard {
        path: &temporary,
        armed: true,
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut staged_options = options.clone();
    let mut file = staged_options.read(true).open(&temporary)?;
    let staged = write(&mut file).and_then(|()| file.sync_all());
    let result = staged.and_then(|()| {
        let path = Path::new(name);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
        let extension = path.extension().and_then(|s| s.to_str());
        for suffix in 0..10_000 {
            let candidate = match (suffix, extension) {
                (0, _) => dest_dir.join(name),
                (_, Some(ext)) => dest_dir.join(format!("{stem} ({suffix}).{ext}")),
                _ => dest_dir.join(format!("{stem} ({suffix})")),
            };
            // Linking publishes the complete file without replacing an occupied name.
            let published = match link(&temporary, &candidate) {
                Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                    match options.open(&candidate) {
                        Ok(mut output) => {
                            // The destination may be visible before the copy completes.
                            let copied = file
                                .rewind()
                                .and_then(|()| io::copy(&mut file, &mut output))
                                .and_then(|_| output.sync_all());
                            drop(output);
                            if let Err(error) = copied {
                                fs::remove_file(&candidate)?;
                                return Err(error);
                            }
                            Ok(())
                        }
                        Err(error) => Err(error),
                    }
                }
                result => result,
            };
            match published {
                Ok(()) => return Ok(candidate),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    });
    drop(file);
    let cleanup = fs::remove_file(&temporary);
    temp_guard.armed = false;
    let path = result?;
    cleanup?;
    sync_parent(&path)?;
    Ok(path)
}

fn random_32() -> Result<Zeroizing<[u8; 32]>, SecretChatError> {
    let mut bytes = Zeroizing::new([0; 32]);
    random_fill(&mut bytes[..])?;
    Ok(bytes)
}

fn random_fill(bytes: &mut [u8]) -> Result<(), SecretChatError> {
    if bytes.is_empty() {
        return Ok(());
    }
    getrandom::fill(bytes).map_err(|_| SecretChatError::EntropyUnavailable {
        reason: "could not generate secret media randomness".into(),
    })
}

pub(crate) fn parameter(reason: &str) -> SecretChatError {
    SecretChatError::ParameterRejected {
        chat_id: None,
        reason: reason.into(),
    }
}

fn message_rejected(reason: &str) -> SecretChatError {
    SecretChatError::MessageRejected {
        chat_id: None,
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_media_atomic_falls_back_to_create_new_when_hard_link_unsupported() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let occupied = directory.path().join("media.bin");
        fs::write(&occupied, b"original")?;
        let path = publish_media_with(
            directory.path(),
            "media.bin",
            |file| file.write_all(b"download"),
            |_, _| Err(io::ErrorKind::Unsupported.into()),
        )?;
        assert_eq!(path, directory.path().join("media (1).bin"));
        assert_eq!(fs::read(occupied)?, b"original");
        assert_eq!(fs::read(path)?, b"download");
        assert_eq!(directory.path().read_dir()?.count(), 2);
        Ok(())
    }
}
