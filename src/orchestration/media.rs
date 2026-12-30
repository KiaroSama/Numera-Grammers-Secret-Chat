use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use zeroize::Zeroizing;

use crate::{
    errors::SecretChatError,
    media::{
        EncryptedMediaKey, ForwardMediaReference, MediaAttachmentDescriptor, SecretMediaKind,
        build_forward_media_descriptor, compute_file_key_fingerprint, decrypt_media_payload,
        encrypt_media_payload, parameter, safe_filename, save_media_atomic,
    },
    transport::{EncryptedFileRef, EncryptedFileUpload, EstablishmentTransport},
};

/// Per-operation ceilings for both plaintext and block-padded ciphertext.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaBudgets {
    pub max_upload_bytes: usize,
    pub max_download_bytes: usize,
}

impl Default for MediaBudgets {
    fn default() -> Self {
        Self {
            max_upload_bytes: 64 * 1024 * 1024,
            max_download_bytes: 64 * 1024 * 1024,
        }
    }
}

pub struct SentEncryptedMedia {
    pub chat_id: i32,
    pub kind: SecretMediaKind,
    pub upload: EncryptedFileUpload,
    pub key: EncryptedMediaKey,
    pub date: i32,
    pub plaintext_size: usize,
}

impl fmt::Debug for SentEncryptedMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentEncryptedMedia")
            .field("chat_id", &self.chat_id)
            .field("kind", &self.kind)
            .field("date", &self.date)
            .field("plaintext_size", &self.plaintext_size)
            .finish_non_exhaustive()
    }
}

/// Coordinates file I/O on a caller-authorized transport. The caller owns protocol
/// frames, sequence state, and retries. A dropped send can leave uploaded parts or
/// an unconfirmed send; it does not roll back RPCs already dispatched.
pub struct MediaOrchestrator<T: EstablishmentTransport> {
    transport: Arc<T>,
    budgets: MediaBudgets,
}

impl<T: EstablishmentTransport> MediaOrchestrator<T> {
    pub fn new(transport: Arc<T>, budgets: MediaBudgets) -> Result<Self, SecretChatError> {
        if budgets.max_upload_bytes == 0 || budgets.max_download_bytes == 0 {
            return Err(parameter("media byte ceilings must be positive"));
        }
        Ok(Self { transport, budgets })
    }

    /// Dispatches an opaque caller-supplied frame. Use `send_encrypted_media_with_frame`
    /// when the frame must include the generated file key and IV.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_encrypted_media(
        &self,
        chat_id: i32,
        access_hash: i64,
        kind: SecretMediaKind,
        plaintext: &[u8],
        encrypted_frame: Vec<u8>,
        random_id: i64,
    ) -> Result<SentEncryptedMedia, SecretChatError> {
        self.send_encrypted_media_with_frame(
            chat_id,
            access_hash,
            kind,
            plaintext,
            random_id,
            |_| Ok(encrypted_frame),
        )
        .await
    }

    /// Builds the caller's encrypted frame with the actual media key, before any RPC.
    /// The frame builder should not commit sequence state: it can run even when the
    /// upload or send subsequently fails or is cancelled.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_encrypted_media_with_frame(
        &self,
        chat_id: i32,
        access_hash: i64,
        kind: SecretMediaKind,
        plaintext: &[u8],
        random_id: i64,
        build_frame: impl FnOnce(&EncryptedMediaKey) -> Result<Vec<u8>, SecretChatError>,
    ) -> Result<SentEncryptedMedia, SecretChatError> {
        let plaintext_size = plaintext.len();
        if padded_size(plaintext_size)? > self.budgets.max_upload_bytes {
            return Err(parameter("media exceeds the upload byte ceiling"));
        }
        let (ciphertext, key) = encrypt_media_payload(plaintext)?;
        let frame = build_frame(&key)?;
        let upload = self
            .transport
            .upload_encrypted_bytes(ciphertext, key.fingerprint)
            .await?;
        if upload.key_fingerprint != key.fingerprint {
            return Err(parameter(
                "upload returned an unexpected media key fingerprint",
            ));
        }
        let date = self
            .transport
            .send_encrypted_file(chat_id, access_hash, random_id, frame, upload.clone())
            .await?;
        Ok(SentEncryptedMedia {
            chat_id,
            kind,
            upload,
            key,
            date,
            plaintext_size,
        })
    }

    /// Checks the declared size before download and the returned length before
    /// decrypting. Telegram's file format has no authentication tag.
    pub async fn download_and_save_media(
        &self,
        file: &EncryptedFileRef,
        expected_size: usize,
        key: &EncryptedMediaKey,
        dest_dir: &Path,
        suggested_name: &str,
    ) -> Result<PathBuf, SecretChatError> {
        let padded = padded_size(expected_size)?;
        if padded > self.budgets.max_download_bytes || file.size != padded as i64 {
            return Err(parameter(
                "encrypted file size does not match the expected size or byte ceiling",
            ));
        }
        if file.id == 0 || file.dc_id <= 0 || !safe_filename(suggested_name) {
            return Err(parameter("invalid encrypted media location or filename"));
        }
        if file.key_fingerprint != key.fingerprint
            || compute_file_key_fingerprint(&key.key, &key.iv) != key.fingerprint
        {
            return Err(parameter("encrypted media key fingerprint mismatch"));
        }
        let ciphertext = self.transport.download_encrypted_bytes(file).await?;
        if ciphertext.len() != padded {
            return Err(parameter(
                "download returned an unexpected encrypted file length",
            ));
        }
        let plaintext = Zeroizing::new(decrypt_media_payload(&ciphertext, expected_size, key)?);
        save_media_atomic(
            dest_dir,
            suggested_name,
            &plaintext,
            self.budgets.max_download_bytes,
        )
    }

    /// Reuses the original server file handle; transfers no attachment bytes.
    /// The encrypted frame must describe this same attachment and new caption.
    #[allow(clippy::too_many_arguments)]
    pub async fn forward_encrypted_media(
        &self,
        chat_id: i32,
        access_hash: i64,
        reference: &ForwardMediaReference,
        new_caption: Option<String>,
        encrypted_frame: Vec<u8>,
        random_id: i64,
    ) -> Result<(MediaAttachmentDescriptor, i32), SecretChatError> {
        let descriptor = build_forward_media_descriptor(reference, new_caption)?;
        let size = i64::try_from(descriptor.size_bytes.next_multiple_of(16))
            .map_err(|_| parameter("invalid forwarded media size"))?;
        let file = EncryptedFileRef {
            id: descriptor.file_id,
            access_hash: descriptor.access_hash,
            size,
            dc_id: descriptor.dc_id,
            key_fingerprint: descriptor.key.fingerprint,
        };
        let date = self
            .transport
            .send_encrypted_file_reference(chat_id, access_hash, random_id, encrypted_frame, file)
            .await?;
        Ok((descriptor, date))
    }
}

fn padded_size(size: usize) -> Result<usize, SecretChatError> {
    size.checked_next_multiple_of(16)
        .filter(|&padded| (1..=4 * 1024 * 1024 * 1024u64).contains(&(padded as u64)))
        .ok_or_else(|| parameter("invalid encrypted media size"))
}
