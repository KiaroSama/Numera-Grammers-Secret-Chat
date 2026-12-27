//! Bounded sliding-window concurrent downloads with retry/`FLOOD_WAIT` and one-pass decryption.
use super::{
    MediaReference, config::current_transfer_config, retry::invoke_part_with_retry,
    transfer::TransferGuard, upload::PART_SIZE,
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
    let bytes = invoke_part_with_retry(
        guard,
        config,
        || {
            let mut download = client.iter_download(target).skip_chunks(skip);
            async move { download.next().await }
        },
        |chunk| {
            chunk
                .as_ref()
                .is_some_and(|data| data.len() == expected_len)
        },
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
    let parts = reference.validate()?;
    parts.key.verify(reference.key_fingerprint)?;
    let expected =
        usize::try_from(crate::files::encrypted_size(parts.size)?).map_err(|_| Error::Capacity)?;
    let total_chunks = expected.div_ceil(PART_SIZE);
    let absolute = std::path::absolute(path).map_err(|_| Error::Storage)?;

    // Fetch chunk 0 sequentially first so binding/auth failures abort before fan-out.
    let first_chunk = if total_chunks > 0 {
        let len = chunk_expected_len(expected, 0);
        Some(fetch_chunk_with_retry(client, reference, 0, len, &guard, config).await?)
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
            mpsc::channel::<(usize, Vec<u8>, tokio::sync::OwnedSemaphorePermit)>(window);
        let mut set = JoinSet::new();
        for _ in 0..workers {
            let client = client.clone();
            let reference = reference.clone();
            let guard = Arc::clone(&guard);
            let next_index = Arc::clone(&next_index);
            let window_sem = Arc::clone(&window_sem);
            let tx = tx.clone();
            set.spawn(async move {
                loop {
                    let Ok(permit) = window_sem.clone().acquire_owned().await else {
                        return Ok::<(), Error>(());
                    };
                    let idx = next_index.fetch_add(1, Ordering::AcqRel);
                    if idx >= total_chunks {
                        return Ok::<(), Error>(());
                    }
                    let len = chunk_expected_len(expected, idx);
                    let chunk =
                        fetch_chunk_with_retry(&client, &reference, idx, len, &guard, config)
                            .await?;
                    // Hold permit until this chunk is written in order so pending RAM stays capped.
                    if tx.send((idx, chunk, permit)).await.is_err() {
                        return Ok(());
                    }
                }
            });
        }
        drop(tx);

        let mut next_needed = 1usize;
        let mut pending: BTreeMap<usize, (Vec<u8>, tokio::sync::OwnedSemaphorePermit)> =
            BTreeMap::new();
        while next_needed < total_chunks {
            let Some((idx, chunk, permit)) = rx.recv().await else {
                break;
            };
            pending.insert(idx, (chunk, permit));
            while let Some((mut ordered, permit)) = pending.remove(&next_needed) {
                let write_guard = Arc::clone(&guard);
                saver = super::blocking::spawn(move |cancelled| {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(Error::ManagerStopping);
                    }
                    write_guard()?;
                    saver.write_encrypted_chunk(&mut ordered)?;
                    Ok(saver)
                })?
                .await
                .map_err(|_| Error::Storage)??;
                drop(permit);
                next_needed += 1;
            }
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
    let first = fetch_chunk_with_retry(client, &target, 0, first_len, guard, config).await?;
    buffer[..first_len].copy_from_slice(&first);
    if total_chunks == 1 {
        return Ok(buffer);
    }
    let workers = (total_chunks - 1).min(config.download_workers);
    let next_index = Arc::new(AtomicUsize::new(1));
    let (tx, mut rx) = mpsc::channel::<(usize, Vec<u8>)>(config.download_workers);
    let mut set = JoinSet::new();
    for _ in 0..workers {
        let client = client.clone();
        let target = target.clone();
        let guard = Arc::clone(guard);
        let next_index = Arc::clone(&next_index);
        let tx = tx.clone();
        set.spawn(async move {
            loop {
                let idx = next_index.fetch_add(1, Ordering::AcqRel);
                if idx >= total_chunks {
                    return Ok::<(), Error>(());
                }
                let len = chunk_expected_len(expected, idx);
                let chunk =
                    fetch_chunk_with_retry(&client, &target, idx, len, &guard, config).await?;
                if tx.send((idx, chunk)).await.is_err() {
                    return Ok(());
                }
            }
        });
    }
    drop(tx);
    let mut received = 1usize;
    while let Some((idx, chunk)) = rx.recv().await {
        let start = idx * PART_SIZE;
        buffer[start..start + chunk.len()].copy_from_slice(&chunk);
        received += 1;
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
