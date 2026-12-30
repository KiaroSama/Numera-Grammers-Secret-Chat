use super::*;
use crate::{
    files::FileKey,
    media::{TransferConfig, config::scope_transfer},
    types,
};
use grammers_session::storages::MemorySession;
use std::sync::atomic::AtomicU64;

fn dropped_client() -> Client {
    let grammers_mtsender::SenderPool { handle, .. } =
        grammers_mtsender::SenderPool::new(Arc::new(MemorySession::default()), 123);
    Client::new(handle)
}

fn no_retry_config() -> TransferConfig {
    TransferConfig {
        part_retries: 0,
        max_flood_wait_seconds: 0,
        ..Default::default()
    }
}

fn make_reference(size: i64, fingerprint: Option<i32>) -> Result<(FileKey, MediaReference)> {
    let key = FileKey::generate()?;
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
            key_fingerprint: fingerprint.unwrap_or_else(|| key.fingerprint()),
        },
        &media,
    )?;
    Ok((key, reference))
}

#[test]
fn chunk_expected_len_handles_boundaries() {
    assert_eq!(chunk_expected_len(0, 0), 0);
    assert_eq!(chunk_expected_len(64, 0), 64);
    assert_eq!(chunk_expected_len(PART_SIZE, 0), PART_SIZE);
    assert_eq!(chunk_expected_len(PART_SIZE * 2 + 17, 0), PART_SIZE);
    assert_eq!(chunk_expected_len(PART_SIZE * 2 + 17, 1), PART_SIZE);
    assert_eq!(chunk_expected_len(PART_SIZE * 2 + 17, 2), 17);
    assert_eq!(chunk_expected_len(PART_SIZE, usize::MAX), 0);
}

#[test]
fn external_document_downloadable_exposes_metadata() {
    let target = ExternalDocumentDownloadable {
        id: 42,
        access_hash: 99,
        dc_id: 4,
        size: 128,
    };
    assert_eq!(target.size(), Some(128));
    assert_eq!(target.dc_id(), Some(4));
    assert!(matches!(
        target.to_raw_input_location(),
        Some(tl::enums::InputFileLocation::InputDocumentFileLocation(loc))
            if loc.id == 42 && loc.access_hash == 99 && loc.thumb_size.is_empty()
    ));
}

#[tokio::test]
async fn download_file_guarded_checks_guard_and_dropped_transport() -> Result<()> {
    let client = dropped_client();
    let (_key, reference) = make_reference(64, None)?;
    let dir = tempfile::tempdir().map_err(|_| Error::Storage)?;
    let target = dir.path().join("out.bin");

    let denied: TransferGuard = Arc::new(|| Err(Error::Authorization));
    assert_eq!(
        download_file_guarded(&client, &reference, &target, denied)
            .await
            .unwrap_err(),
        Error::Authorization
    );

    let bad_fp = make_reference(64, Some(12345));
    assert!(matches!(bad_fp, Err(Error::Fingerprint | Error::Media)));

    let ok_guard: TransferGuard = Arc::new(|| Ok(()));
    let err = scope_transfer(
        no_retry_config(),
        Arc::new(AtomicU64::new(0)),
        download_file_guarded(&client, &reference, &target, ok_guard),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Error::Transport);
    assert!(!target.exists());
    Ok(())
}

#[tokio::test]
async fn download_bytes_guarded_checks_guard_capacity_and_transport() -> Result<()> {
    let client = dropped_client();
    let (_key, reference) = make_reference(64, None)?;

    let denied: TransferGuard = Arc::new(|| Err(Error::Authorization));
    assert_eq!(
        download_bytes_guarded(&client, &reference, 1024, denied)
            .await
            .unwrap_err(),
        Error::Authorization
    );

    let ok_guard: TransferGuard = Arc::new(|| Ok(()));
    assert_eq!(
        download_bytes_guarded(&client, &reference, 32, Arc::clone(&ok_guard))
            .await
            .unwrap_err(),
        Error::Capacity
    );

    let err = scope_transfer(
        no_retry_config(),
        Arc::new(AtomicU64::new(0)),
        download_bytes_guarded(&client, &reference, 1024, ok_guard),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Error::Transport);
    Ok(())
}

#[tokio::test]
async fn download_external_document_guarded_validates_inputs() -> Result<()> {
    let client = dropped_client();
    let valid_doc = types::DecryptedMessageMediaExternalDocument {
        id: 10,
        access_hash: 20,
        date: 1,
        mime_type: "image/webp".into(),
        size: 64,
        thumb: types::PhotoSizeEmpty { r#type: "s".into() }.into(),
        dc_id: 2,
        attributes: Vec::new(),
    };
    let denied: TransferGuard = Arc::new(|| Err(Error::Authorization));
    assert_eq!(
        download_external_document_guarded(&client, &valid_doc, 1024, denied)
            .await
            .unwrap_err(),
        Error::Authorization
    );

    let ok_guard: TransferGuard = Arc::new(|| Ok(()));
    assert_eq!(
        download_external_document_guarded(&client, &valid_doc, 0, Arc::clone(&ok_guard))
            .await
            .unwrap_err(),
        Error::MediaField { field: "max_bytes" }
    );
    assert_eq!(
        download_external_document_guarded(&client, &valid_doc, 16, Arc::clone(&ok_guard))
            .await
            .unwrap_err(),
        Error::Capacity
    );

    let bad_doc = types::DecryptedMessageMediaExternalDocument {
        id: 0,
        ..valid_doc.clone()
    };
    assert_eq!(
        download_external_document_guarded(&client, &bad_doc, 1024, Arc::clone(&ok_guard))
            .await
            .unwrap_err(),
        Error::Media
    );

    let empty_doc = types::DecryptedMessageMediaExternalDocument {
        size: 0,
        ..valid_doc.clone()
    };
    let bytes =
        download_external_document_guarded(&client, &empty_doc, 1024, Arc::clone(&ok_guard))
            .await?;
    assert!(bytes.is_empty());

    let err = scope_transfer(
        no_retry_config(),
        Arc::new(AtomicU64::new(0)),
        download_external_document_guarded(&client, &valid_doc, 1024, ok_guard),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Error::Transport);
    Ok(())
}
