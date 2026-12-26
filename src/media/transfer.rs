use super::{MediaReference, SourceReader};
use crate::{
    error::{Error, Result},
    files::FileKey,
};
use grammers_client::Client;
use grammers_tl_types as tl;
use std::{
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
pub(crate) type TransferGuard = Arc<dyn Fn() -> Result<()> + Send + Sync>;

pub async fn upload_file(
    client: &Client,
    source: &mut SourceReader,
    key: &FileKey,
) -> Result<tl::enums::InputEncryptedFile> {
    upload_file_guarded(client, source, key, Arc::new(|| Ok(()))).await
}
pub(crate) async fn upload_file_guarded(
    client: &Client,
    source: &mut SourceReader,
    key: &FileKey,
    guard: TransferGuard,
) -> Result<tl::enums::InputEncryptedFile> {
    guard()?;
    super::upload::upload(client, source, key, guard).await
}
pub async fn download_file(
    client: &Client,
    reference: &MediaReference,
    path: &Path,
) -> Result<PathBuf> {
    download_file_guarded(client, reference, path, Arc::new(|| Ok(()))).await
}
pub(crate) async fn download_file_guarded(
    client: &Client,
    reference: &MediaReference,
    path: &Path,
    guard: TransferGuard,
) -> Result<PathBuf> {
    guard()?;
    let parts = reference.validate()?;
    let expected =
        usize::try_from(crate::files::encrypted_size(parts.size)?).map_err(|_| Error::Capacity)?;
    let absolute = std::path::absolute(path).map_err(|_| Error::Storage)?;
    let parent = absolute.parent().ok_or(Error::Storage)?.to_owned();
    let temporary_guard = Arc::clone(&guard);
    let temporary = super::blocking::spawn(move |cancelled| {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::ManagerStopping);
        }
        temporary_guard()?;
        std::fs::create_dir_all(&parent).map_err(|_| Error::Storage)?;
        tempfile::tempfile_in(parent).map_err(|_| Error::Storage)
    })?
    .await
    .map_err(|_| Error::Storage)??;
    let mut temporary = temporary;
    let mut written = 0usize;
    let mut download = client.iter_download(reference);
    loop {
        guard()?;
        let response = download.next().await;
        guard()?;
        let Some(bytes) = response.map_err(|_| Error::Transport)? else {
            break;
        };
        written = written
            .checked_add(bytes.len())
            .filter(|total| *total <= expected)
            .ok_or(Error::Media)?;
        let write_guard = Arc::clone(&guard);
        temporary = super::blocking::spawn(move |cancelled| {
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                return Err(Error::ManagerStopping);
            }
            write_guard()?;
            temporary.write_all(&bytes).map_err(|_| Error::Storage)?;
            Ok(temporary)
        })?
        .await
        .map_err(|_| Error::Storage)??;
    }
    if written != expected {
        return Err(Error::Media);
    }
    let fingerprint = reference.key_fingerprint;
    super::blocking::spawn(move |cancelled| {
        guard()?;
        temporary.flush().map_err(|_| Error::Storage)?;
        temporary
            .seek(SeekFrom::Start(0))
            .map_err(|_| Error::Storage)?;
        crate::files::save_file_if(
            &mut temporary,
            &absolute,
            parts.size,
            &parts.key,
            fingerprint,
            || {
                if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                    Err(Error::ManagerStopping)
                } else {
                    guard()
                }
            },
        )?;
        Ok(absolute)
    })?
    .await
    .map_err(|_| Error::Storage)?
}
/// Receive in bounded RAM; this path never creates a file or temporary directory.
pub async fn download_bytes(
    client: &Client,
    reference: &MediaReference,
    maximum: usize,
) -> Result<Vec<u8>> {
    download_bytes_guarded(client, reference, maximum, Arc::new(|| Ok(())))
        .await
        .map(|mut plaintext| std::mem::take(&mut *plaintext))
}
pub(crate) async fn download_bytes_guarded(
    client: &Client,
    reference: &MediaReference,
    maximum: usize,
    guard: TransferGuard,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    guard()?;
    let parts = reference.validate()?;
    let size = usize::try_from(parts.size).map_err(|_| Error::Capacity)?;
    if size > maximum {
        return Err(Error::Capacity);
    }
    let expected =
        usize::try_from(crate::files::encrypted_size(parts.size)?).map_err(|_| Error::Capacity)?;
    let mut encrypted = zeroize::Zeroizing::new(Vec::new());
    encrypted
        .try_reserve(expected.min(4 * 1024 * 1024))
        .map_err(|_| Error::Capacity)?;
    let mut download = client.iter_download(reference);
    loop {
        guard()?;
        let response = download.next().await;
        guard()?;
        let Some(bytes) = response.map_err(|_| Error::Transport)? else {
            break;
        };
        if encrypted
            .len()
            .checked_add(bytes.len())
            .is_none_or(|total| total > expected)
        {
            return Err(Error::Media);
        }
        encrypted
            .try_reserve(bytes.len())
            .map_err(|_| Error::Capacity)?;
        encrypted.extend_from_slice(&bytes);
    }
    if encrypted.len() != expected {
        return Err(Error::Media);
    }
    super::blocking::spawn(move |cancelled| {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::ManagerStopping);
        }
        guard()?;
        // An abandoned worker result must scrub plaintext as well as ciphertext.
        let mut plaintext = zeroize::Zeroizing::new(Vec::new());
        plaintext
            .try_reserve_exact(size)
            .map_err(|_| Error::Capacity)?;
        crate::files::decrypt_file(
            &mut encrypted.as_slice(),
            &mut *plaintext,
            parts.size,
            &parts.key,
        )?;
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::ManagerStopping);
        }
        guard()?;
        Ok(plaintext)
    })?
    .await
    .map_err(|_| Error::Storage)?
}

/// Validate required metadata for a cloud-hosted `DecryptedMessageMediaExternalDocument`.
pub fn validate_external_document(
    document: &crate::types::DecryptedMessageMediaExternalDocument,
) -> Result<u64> {
    if document.id == 0 || document.dc_id <= 0 || document.mime_type.is_empty() {
        return Err(Error::Media);
    }
    u64::try_from(document.size).map_err(|_| Error::Media)
}

struct ExternalDocumentDownloadable {
    id: i64,
    access_hash: i64,
    dc_id: i32,
    size: usize,
}

impl grammers_client::media::Downloadable for ExternalDocumentDownloadable {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(
            tl::types::InputDocumentFileLocation {
                id: self.id,
                access_hash: self.access_hash,
                file_reference: Vec::new(),
                thumb_size: String::new(),
            }
            .into(),
        )
    }
    fn size(&self) -> Option<usize> {
        Some(self.size)
    }
    fn dc_id(&self) -> Option<i32> {
        Some(self.dc_id)
    }
}

/// Download a cloud-hosted `DecryptedMessageMediaExternalDocument` (e.g. a secret-chat sticker)
/// into bounded RAM without creating temporary files.
pub(crate) async fn download_external_document_guarded(
    client: &Client,
    document: &crate::types::DecryptedMessageMediaExternalDocument,
    maximum: usize,
    guard: TransferGuard,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    guard()?;
    if maximum == 0 {
        return Err(Error::MediaField { field: "max_bytes" });
    }
    let declared = validate_external_document(document)?;
    let size = usize::try_from(declared).map_err(|_| Error::Capacity)?;
    if size > maximum {
        return Err(Error::Capacity);
    }
    let target = ExternalDocumentDownloadable {
        id: document.id,
        access_hash: document.access_hash,
        dc_id: document.dc_id,
        size,
    };
    let mut output = zeroize::Zeroizing::new(Vec::new());
    output
        .try_reserve(size.min(4 * 1024 * 1024))
        .map_err(|_| Error::Capacity)?;
    let mut download = client.iter_download(&target);
    loop {
        guard()?;
        let response = download.next().await;
        guard()?;
        let Some(bytes) = response.map_err(|_| Error::Transport)? else {
            break;
        };
        if output
            .len()
            .checked_add(bytes.len())
            .is_none_or(|total| total > maximum)
        {
            return Err(Error::Capacity);
        }
        output
            .try_reserve(bytes.len())
            .map_err(|_| Error::Capacity)?;
        output.extend_from_slice(&bytes);
    }
    if output.len() != size {
        return Err(Error::Media);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types;
    use grammers_session::storages::MemorySession;

    #[tokio::test]
    async fn ram_download_refuses_oversized_declared_media_before_request() -> Result<()> {
        let pool = grammers_mtsender::SenderPool::new(Arc::new(MemorySession::default()), 123);
        let client = Client::new(pool.handle.clone());
        let key = FileKey::generate()?;
        let size = i64::MAX;
        let media = types::DecryptedMessageMediaDocument {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: Vec::new(),
            caption: String::new(),
        }
        .into();
        let reference = MediaReference::new(
            7,
            &tl::types::EncryptedFile {
                id: 1,
                access_hash: 2,
                dc_id: 2,
                size,
                key_fingerprint: key.fingerprint(),
            },
            &media,
        )?;
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            download_bytes(&client, &reference, 1024),
        )
        .await;
        assert!(matches!(result, Ok(Err(Error::Capacity))));
        Ok(())
    }
}
