use super::{MediaReference, SourceReader};
use crate::{
    error::{Error, Result},
    files::FileKey,
};
use grammers_client::Client;
use grammers_tl_types as tl;
use std::{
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
    super::download::download_file_guarded(client, reference, path, guard).await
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
    super::download::download_bytes_guarded(client, reference, maximum, guard).await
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

/// Download a cloud-hosted `DecryptedMessageMediaExternalDocument` (e.g. a secret-chat sticker)
/// into bounded RAM without creating temporary files.
pub(crate) async fn download_external_document_guarded(
    client: &Client,
    document: &crate::types::DecryptedMessageMediaExternalDocument,
    maximum: usize,
    guard: TransferGuard,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    super::download::download_external_document_guarded(client, document, maximum, guard).await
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
                size,
                dc_id: 2,
                key_fingerprint: key.fingerprint(),
            },
            &media,
        )?;
        assert_eq!(
            download_bytes(&client, &reference, 1024).await.unwrap_err(),
            Error::Capacity
        );
        Ok(())
    }

    fn dropped_client() -> Client {
        let grammers_mtsender::SenderPool { handle, .. } =
            grammers_mtsender::SenderPool::new(Arc::new(MemorySession::default()), 123);
        Client::new(handle)
    }

    fn no_retry_config() -> crate::media::TransferConfig {
        crate::media::TransferConfig {
            part_retries: 0,
            max_flood_wait_seconds: 0,
            ..Default::default()
        }
    }

    #[test]
    fn validate_external_document_rejects_invalid_fields() {
        let base = types::DecryptedMessageMediaExternalDocument {
            id: 1,
            access_hash: 2,
            date: 3,
            mime_type: "image/webp".into(),
            size: 42,
            thumb: types::PhotoSizeEmpty { r#type: "s".into() }.into(),
            dc_id: 2,
            attributes: Vec::new(),
        };
        assert_eq!(validate_external_document(&base), Ok(42));
        assert_eq!(
            validate_external_document(&types::DecryptedMessageMediaExternalDocument {
                id: 0,
                ..base.clone()
            }),
            Err(Error::Media)
        );
        assert_eq!(
            validate_external_document(&types::DecryptedMessageMediaExternalDocument {
                dc_id: 0,
                ..base.clone()
            }),
            Err(Error::Media)
        );
        assert_eq!(
            validate_external_document(&types::DecryptedMessageMediaExternalDocument {
                mime_type: String::new(),
                ..base.clone()
            }),
            Err(Error::Media)
        );
        assert_eq!(
            validate_external_document(&types::DecryptedMessageMediaExternalDocument {
                size: -1,
                ..base
            }),
            Err(Error::Media)
        );
    }

    #[tokio::test]
    async fn upload_and_download_wrappers_fail_fast_on_guard_or_dropped_transport() -> Result<()> {
        let client = dropped_client();
        let key = FileKey::generate()?;
        let mut small = crate::media::FileSource::bytes(vec![0xAB; 64], "small.bin")?.open()?;

        let denied: TransferGuard = Arc::new(|| Err(Error::Authorization));
        assert_eq!(
            upload_file_guarded(&client, &mut small, &key, denied)
                .await
                .unwrap_err(),
            Error::Authorization
        );

        let err = crate::media::config::scope_transfer(
            no_retry_config(),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            upload_file(&client, &mut small, &key),
        )
        .await
        .unwrap_err();
        assert_eq!(err, Error::Transport);

        let mut big =
            crate::media::FileSource::bytes(vec![0xCD; 10 * 1024 * 1024 + 64], "big.bin")?
                .open()?;
        let err = crate::media::config::scope_transfer(
            no_retry_config(),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            upload_file(&client, &mut big, &key),
        )
        .await
        .unwrap_err();
        assert_eq!(err, Error::Transport);

        let media = types::DecryptedMessageMediaDocument {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: 64,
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
                size: 64,
                dc_id: 2,
                key_fingerprint: key.fingerprint(),
            },
            &media,
        )?;
        let dir = tempfile::tempdir().map_err(|_| Error::Storage)?;
        let dst = dir.path().join("wrapped.bin");
        let err = crate::media::config::scope_transfer(
            no_retry_config(),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            download_file(&client, &reference, &dst),
        )
        .await
        .unwrap_err();
        assert_eq!(err, Error::Transport);
        assert!(!dst.exists());
        Ok(())
    }
}
