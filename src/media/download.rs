//! Bounded sliding-window concurrent downloads with retry/`FLOOD_WAIT` and one-pass decryption.
use super::{
    MediaReference,
    config::{capture_transfer_scope, current_transfer_config, scope_captured},
    retry::invoke_part_with_retry,
    transfer::TransferGuard,
    upload::PART_SIZE,
};
use crate::{
    error::{Error, Result},
    files::StreamingDecryptSaver,
};
use grammers_client::{Client, media::Downloadable};
use grammers_tl_types as tl;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{sync::mpsc, task::JoinSet};
use zeroize::Zeroizing;

pub(crate) async fn fetch_chunk_with_retry<D: Downloadable>(
    client: &Client,
    target: &D,
    chunk_index: usize,
    expected_len: usize,
    guard: &TransferGuard,
    config: super::TransferConfig,
) -> Result<Vec<u8>> {
    let skip = i32::try_from(chunk_index).map_err(|_| Error::Capacity)?;
    let _global_permit = match super::config::current_limiters() {
        Some(limiters) => {
            let _wait = limiters.enter_wait();
            match super::config::current_download_part_semaphore() {
                Some(sem) => Some(sem.acquire_owned().await.map_err(|_| Error::Paused)?),
                None => None,
            }
        }
        None => None,
    };
    let bytes = invoke_part_with_retry(
        guard,
        config,
        || {
            let mut download = client.iter_download(target).skip_chunks(skip);
            async move { download.next().await }
        },
        |_| true,
    )
    .await?
    .ok_or(Error::Media)?;
    if bytes.len() != expected_len {
        return Err(Error::Media);
    }
    Ok(bytes)
}

fn chunk_expected_len(total: usize, index: usize) -> usize {
    let start = index.saturating_mul(PART_SIZE);
    total.saturating_sub(start).min(PART_SIZE)
}

/// Download and decrypt an encrypted secret-chat file in a single streaming disk pass.
pub(crate) async fn download_file_guarded(
    client: &Client,
    reference: &MediaReference,
    path: &Path,
    guard: TransferGuard,
) -> Result<PathBuf> {
    guard()?;
    let config = current_transfer_config();
    let transfer_scope = capture_transfer_scope();
    let parts = reference.validate()?;
    parts.key.verify(reference.key_fingerprint)?;
    let expected =
        usize::try_from(crate::files::encrypted_size(parts.size)?).map_err(|_| Error::Capacity)?;
    let total_chunks = expected.div_ceil(PART_SIZE);
    let absolute = std::path::absolute(path).map_err(|_| Error::Storage)?;

    // Fetch chunk 0 sequentially first so binding/auth failures abort before fan-out.
    let first_chunk = if total_chunks > 0 {
        let len = chunk_expected_len(expected, 0);
        Some(Zeroizing::new(
            fetch_chunk_with_retry(client, reference, 0, len, &guard, config).await?,
        ))
    } else {
        None
    };

    let init_guard = Arc::clone(&guard);
    let init_path = absolute.clone();
    let init_key = parts.key.clone();
    let fingerprint = reference.key_fingerprint;
    let mut saver = super::blocking::spawn(move |cancelled| {
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::ManagerStopping);
        }
        init_guard()?;
        let mut saver =
            StreamingDecryptSaver::create(&init_path, parts.size, &init_key, fingerprint)?;
        if let Some(mut chunk) = first_chunk {
            saver.write_encrypted_chunk(&mut chunk)?;
        }
        Ok(saver)
    })?
    .await
    .map_err(|_| Error::Storage)??;

    if total_chunks > 1 {
        let window = config.download_workers;
        let workers = (total_chunks - 1).min(window);
        let next_index = Arc::new(AtomicUsize::new(1));
        let window_sem = Arc::new(tokio::sync::Semaphore::new(window));
        let (tx, mut rx) =
            mpsc::channel::<(usize, Zeroizing<Vec<u8>>, tokio::sync::OwnedSemaphorePermit)>(window);
        let mut set = JoinSet::new();
        for _ in 0..workers {
            let client = client.clone();
            let reference = reference.clone();
            let guard = Arc::clone(&guard);
            let next_index = Arc::clone(&next_index);
            let window_sem = Arc::clone(&window_sem);
            let tx = tx.clone();
            let scope = transfer_scope.clone();
            set.spawn(scope_captured(scope, async move {
                loop {
                    let Ok(permit) = window_sem.clone().acquire_owned().await else {
                        return Ok::<(), Error>(());
                    };
                    let idx = next_index.fetch_add(1, Ordering::AcqRel);
                    if idx >= total_chunks {
                        return Ok::<(), Error>(());
                    }
                    let len = chunk_expected_len(expected, idx);
                    let chunk = Zeroizing::new(
                        fetch_chunk_with_retry(&client, &reference, idx, len, &guard, config)
                            .await?,
                    );
                    // Hold permit until this chunk is written in order so pending RAM stays capped.
                    if tx.send((idx, chunk, permit)).await.is_err() {
                        return Ok(());
                    }
                }
            }));
        }
        drop(tx);

        let mut next_needed = 1usize;
        let mut pending: BTreeMap<usize, (Zeroizing<Vec<u8>>, tokio::sync::OwnedSemaphorePermit)> =
            BTreeMap::new();
        let mut worker_error: Option<Error> = None;
        while next_needed < total_chunks {
            let received = tokio::select! {
                biased;
                joined = set.join_next(), if !set.is_empty() => {
                    match joined {
                        Some(Ok(Ok(()))) => continue,
                        Some(Ok(Err(error))) => {
                            worker_error = Some(error);
                            break;
                        }
                        Some(Err(_)) => {
                            worker_error = Some(Error::Transport);
                            break;
                        }
                        None => continue,
                    }
                }
                item = rx.recv() => item,
            };
            let Some((idx, chunk, permit)) = received else {
                break;
            };
            pending.insert(idx, (chunk, permit));
            // Drain every already-received contiguous chunk so one blocking turn
            // decrypts and writes the whole batch instead of bouncing per 512 KiB.
            let mut batch: Vec<(Zeroizing<Vec<u8>>, tokio::sync::OwnedSemaphorePermit)> =
                Vec::new();
            while let Some(item) = pending.remove(&next_needed) {
                batch.push(item);
                next_needed += 1;
            }
            if !batch.is_empty() {
                let write_guard = Arc::clone(&guard);
                let write_res = super::blocking::spawn(move |cancelled| {
                    for (ordered, _) in batch.iter_mut() {
                        if cancelled.load(Ordering::Acquire) {
                            return Err(Error::ManagerStopping);
                        }
                        write_guard()?;
                        saver.write_encrypted_chunk(ordered)?;
                    }
                    Ok((saver, batch))
                });
                let (updated, _permits) = match write_res {
                    Ok(handle) => match handle.await {
                        Ok(Ok(pair)) => pair,
                        Ok(Err(error)) => {
                            window_sem.close();
                            drop(pending);
                            drop(rx);
                            set.abort_all();
                            while set.join_next().await.is_some() {}
                            return Err(error);
                        }
                        Err(_) => {
                            window_sem.close();
                            drop(pending);
                            drop(rx);
                            set.abort_all();
                            while set.join_next().await.is_some() {}
                            return Err(Error::Storage);
                        }
                    },
                    Err(error) => {
                        window_sem.close();
                        drop(pending);
                        drop(rx);
                        set.abort_all();
                        while set.join_next().await.is_some() {}
                        return Err(error);
                    }
                };
                saver = updated;
            }
        }
        if let Some(error) = worker_error {
            window_sem.close();
            drop(pending);
            drop(rx);
            set.abort_all();
            while set.join_next().await.is_some() {}
            return Err(error);
        }
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    return Err(error);
                }
                Err(_) => {
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    return Err(Error::Transport);
                }
            }
        }
        if next_needed != total_chunks {
            return Err(Error::Media);
        }
    }

    super::blocking::spawn(move |cancelled| {
        saver.finish(|| {
            if cancelled.load(Ordering::Acquire) {
                Err(Error::ManagerStopping)
            } else {
                guard()
            }
        })
    })?
    .await
    .map_err(|_| Error::Storage)?
}

/// Download a bounded target concurrently into one pre-sized `Zeroizing<Vec<u8>>`.
async fn download_into_zeroizing<D: Downloadable + Clone + Send + Sync + 'static>(
    client: &Client,
    target: D,
    expected: usize,
    guard: &TransferGuard,
) -> Result<Zeroizing<Vec<u8>>> {
    guard()?;
    let config = current_transfer_config();
    let transfer_scope = capture_transfer_scope();
    let total_chunks = expected.div_ceil(PART_SIZE);
    let mut buffer = Zeroizing::new(Vec::new());
    buffer
        .try_reserve_exact(expected)
        .map_err(|_| Error::Capacity)?;
    buffer.resize(expected, 0);
    if total_chunks == 0 {
        return Ok(buffer);
    }
    let first_len = chunk_expected_len(expected, 0);
    let first =
        Zeroizing::new(fetch_chunk_with_retry(client, &target, 0, first_len, guard, config).await?);
    buffer[..first_len].copy_from_slice(&first);
    if total_chunks == 1 {
        return Ok(buffer);
    }
    let workers = (total_chunks - 1).min(config.download_workers);
    let next_index = Arc::new(AtomicUsize::new(1));
    let (tx, mut rx) = mpsc::channel::<(usize, Zeroizing<Vec<u8>>)>(config.download_workers);
    let mut set = JoinSet::new();
    for _ in 0..workers {
        let client = client.clone();
        let target = target.clone();
        let guard = Arc::clone(guard);
        let next_index = Arc::clone(&next_index);
        let tx = tx.clone();
        let scope = transfer_scope.clone();
        set.spawn(scope_captured(scope, async move {
            loop {
                let idx = next_index.fetch_add(1, Ordering::AcqRel);
                if idx >= total_chunks {
                    return Ok::<(), Error>(());
                }
                let len = chunk_expected_len(expected, idx);
                let chunk = Zeroizing::new(
                    fetch_chunk_with_retry(&client, &target, idx, len, &guard, config).await?,
                );
                if tx.send((idx, chunk)).await.is_err() {
                    return Ok(());
                }
            }
        }));
    }
    drop(tx);
    let mut received = 1usize;
    let mut worker_error: Option<Error> = None;
    while received < total_chunks {
        let item = tokio::select! {
            biased;
            joined = set.join_next(), if !set.is_empty() => {
                match joined {
                    Some(Ok(Ok(()))) => continue,
                    Some(Ok(Err(error))) => {
                        worker_error = Some(error);
                        break;
                    }
                    Some(Err(_)) => {
                        worker_error = Some(Error::Transport);
                        break;
                    }
                    None => continue,
                }
            }
            msg = rx.recv() => msg,
        };
        let Some((idx, chunk)) = item else {
            break;
        };
        let start = idx * PART_SIZE;
        buffer[start..start + chunk.len()].copy_from_slice(&chunk);
        received += 1;
    }
    if let Some(error) = worker_error {
        drop(rx);
        set.abort_all();
        while set.join_next().await.is_some() {}
        return Err(error);
    }
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                set.abort_all();
                while set.join_next().await.is_some() {}
                return Err(error);
            }
            Err(_) => {
                set.abort_all();
                while set.join_next().await.is_some() {}
                return Err(Error::Transport);
            }
        }
    }
    if received != total_chunks {
        return Err(Error::Media);
    }
    Ok(buffer)
}

/// Receive in bounded RAM with concurrent chunk fetches and in-place AES-IGE decryption.
pub(crate) async fn download_bytes_guarded(
    client: &Client,
    reference: &MediaReference,
    maximum: usize,
    guard: TransferGuard,
) -> Result<Zeroizing<Vec<u8>>> {
    guard()?;
    let parts = reference.validate()?;
    let size = usize::try_from(parts.size).map_err(|_| Error::Capacity)?;
    if size > maximum {
        return Err(Error::Capacity);
    }
    let expected =
        usize::try_from(crate::files::encrypted_size(parts.size)?).map_err(|_| Error::Capacity)?;
    let mut encrypted =
        download_into_zeroizing(client, reference.clone(), expected, &guard).await?;
    super::blocking::spawn(move |cancelled| {
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::ManagerStopping);
        }
        guard()?;
        crate::files::decrypt_in_place(&mut encrypted, parts.size, &parts.key)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::ManagerStopping);
        }
        guard()?;
        Ok(encrypted)
    })?
    .await
    .map_err(|_| Error::Storage)?
}

#[derive(Clone)]
struct ExternalDocumentDownloadable {
    id: i64,
    access_hash: i64,
    dc_id: i32,
    size: usize,
}

impl Downloadable for ExternalDocumentDownloadable {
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

/// Download a cloud-hosted `DecryptedMessageMediaExternalDocument` into bounded RAM.
pub(crate) async fn download_external_document_guarded(
    client: &Client,
    document: &crate::types::DecryptedMessageMediaExternalDocument,
    maximum: usize,
    guard: TransferGuard,
) -> Result<Zeroizing<Vec<u8>>> {
    guard()?;
    if maximum == 0 {
        return Err(Error::MediaField { field: "max_bytes" });
    }
    let declared = super::transfer::validate_external_document(document)?;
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
    download_into_zeroizing(client, target, size, &guard).await
}

#[cfg(test)]
mod tests {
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
}
