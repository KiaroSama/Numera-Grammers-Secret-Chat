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
        atomic::{AtomicI32, AtomicUsize, Ordering},
    },
};
use tokio::{sync::mpsc, task::JoinSet};
use zeroize::Zeroizing;

async fn acquire_download_permit() -> Result<Option<tokio::sync::OwnedSemaphorePermit>> {
    match super::config::current_limiters() {
        Some(limiters) => {
            let _wait = limiters.enter_download_wait();
            match super::config::current_download_part_semaphore() {
                Some(sem) => Ok(Some(sem.acquire_owned().await.map_err(|_| Error::Paused)?)),
                None => Ok(None),
            }
        }
        None => Ok(None),
    }
}

pub(crate) async fn fetch_chunk_with_retry<D: Downloadable>(
    client: &Client,
    target: &D,
    chunk_index: usize,
    expected_len: usize,
    guard: &TransferGuard,
    config: super::TransferConfig,
) -> Result<Vec<u8>> {
    let active_dc = AtomicI32::new(target.dc_id().unwrap_or(0));
    fetch_chunk_with_dc(
        client,
        target,
        chunk_index,
        expected_len,
        guard,
        config,
        &active_dc,
    )
    .await
}

async fn try_get_file_in_dc(
    client: &Client,
    dc_id: i32,
    location: tl::enums::InputFileLocation,
    offset: i64,
    active_dc: &AtomicI32,
) -> std::result::Result<Option<Vec<u8>>, grammers_mtsender::InvocationError> {
    let req = tl::functions::upload::GetFile {
        precise: false,
        cdn_supported: false,
        location,
        offset,
        limit: PART_SIZE as i32,
    };
    let mut authed = false;
    loop {
        match client.invoke_in_dc(dc_id, &req).await {
            Ok(tl::enums::upload::File::File(file)) => return Ok(Some(file.bytes)),
            Ok(tl::enums::upload::File::CdnRedirect(_)) => return Ok(None),
            Err(grammers_mtsender::InvocationError::Rpc(err))
                if !authed && err.name == "AUTH_KEY_UNREGISTERED" =>
            {
                authed = true;
                client.copy_auth_to_dc(dc_id).await?;
            }
            Err(grammers_mtsender::InvocationError::Rpc(err)) if err.code == 303 => {
                if let Some(target_dc) = err
                    .value
                    .and_then(|v| i32::try_from(v).ok())
                    .filter(|v| *v > 0)
                {
                    active_dc.store(target_dc, Ordering::Release);
                }
                return Ok(None);
            }
            Err(other) => return Err(other),
        }
    }
}

async fn fetch_chunk_with_dc<D: Downloadable>(
    client: &Client,
    target: &D,
    chunk_index: usize,
    expected_len: usize,
    guard: &TransferGuard,
    config: super::TransferConfig,
    active_dc: &AtomicI32,
) -> Result<Vec<u8>> {
    let skip = i32::try_from(chunk_index).map_err(|_| Error::Capacity)?;
    let offset = i64::from(skip)
        .checked_mul(PART_SIZE as i64)
        .ok_or(Error::Capacity)?;
    let raw_location = target.to_raw_input_location();
    let bytes = invoke_part_with_retry(
        guard,
        config,
        || async {
            // Acquire the global slot per attempt so FLOOD_WAIT/retry sleeps never starve siblings.
            let _global_permit = acquire_download_permit()
                .await
                .map_err(|_| grammers_mtsender::InvocationError::Dropped("paused"))?;
            let hint_dc = active_dc.load(Ordering::Acquire);
            if let Some(location) = raw_location.as_ref() {
                if hint_dc > 0
                    && let Some(bytes) =
                        try_get_file_in_dc(client, hint_dc, location.clone(), offset, active_dc)
                            .await?
                {
                    return Ok(Some(bytes));
                }
                let fallback_dc = active_dc.load(Ordering::Acquire);
                if fallback_dc > 0
                    && fallback_dc != hint_dc
                    && let Some(bytes) =
                        try_get_file_in_dc(client, fallback_dc, location.clone(), offset, active_dc)
                            .await?
                {
                    return Ok(Some(bytes));
                }
            }
            let refreshed_dc = active_dc.load(Ordering::Acquire);
            let mut download = client.iter_download(target).skip_chunks(skip);
            if refreshed_dc > 0 {
                download = download.with_dc_id(refreshed_dc);
            }
            let result = download.next().await;
            if let Some(dc) = download.dc_id()
                && dc > 0
            {
                active_dc.store(dc, Ordering::Release);
            }
            result
        },
        |_| true,
    )
    .await?
    .ok_or(Error::Media)?;
    super::config::note_download_progress();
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

    let active_dc = Arc::new(AtomicI32::new(reference.dc_id));
    let tracker = super::progress::ProgressTracker::new(
        super::progress::TransferDirection::Download,
        expected as u64,
        total_chunks,
    );
    // Fetch chunk 0 sequentially first so binding/auth failures abort before fan-out.
    let first_chunk = if total_chunks > 0 {
        let len = chunk_expected_len(expected, 0);
        let chunk = Zeroizing::new(
            fetch_chunk_with_dc(client, reference, 0, len, &guard, config, &active_dc).await?,
        );
        tracker.record(len);
        Some(chunk)
    } else {
        None
    };

    let init_guard = Arc::clone(&guard);
    let init_path = absolute.clone();
    let init_key = parts.key.clone();
    let fingerprint = reference.key_fingerprint;
    let saver = super::blocking::spawn(move |cancelled| {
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
        // Decouple reorder buffering from fetch concurrency so out-of-order chunks do not stall workers.
        let reorder_cap = (window * 2).min(total_chunks - 1).min(32);
        let next_index = Arc::new(AtomicUsize::new(1));
        let window_sem = Arc::new(tokio::sync::Semaphore::new(reorder_cap));
        let (tx, mut rx) =
            mpsc::channel::<(usize, Zeroizing<Vec<u8>>, tokio::sync::OwnedSemaphorePermit)>(
                reorder_cap,
            );
        enum WriterMsg {
            Chunk(Zeroizing<Vec<u8>>, tokio::sync::OwnedSemaphorePermit),
            Finish,
        }
        let (writer_tx, mut writer_rx) = mpsc::channel::<WriterMsg>(reorder_cap);

        // One dedicated blocking worker decrypts, writes in order, and finishes the file.
        let writer_guard = Arc::clone(&guard);
        let writer_handle = super::blocking::spawn(move |cancelled| {
            let mut saver = saver;
            while let Some(msg) = writer_rx.blocking_recv() {
                match msg {
                    WriterMsg::Chunk(mut ordered, _permit) => {
                        if cancelled.load(Ordering::Acquire) {
                            return Err(Error::ManagerStopping);
                        }
                        writer_guard()?;
                        saver.write_encrypted_chunk(&mut ordered)?;
                    }
                    WriterMsg::Finish => {
                        return saver.finish(|| {
                            if cancelled.load(Ordering::Acquire) {
                                Err(Error::ManagerStopping)
                            } else {
                                writer_guard()
                            }
                        });
                    }
                }
            }
            Err(Error::ManagerStopping)
        })?;

        let mut set = JoinSet::new();
        for _ in 0..workers {
            let client = client.clone();
            let reference = reference.clone();
            let guard = Arc::clone(&guard);
            let next_index = Arc::clone(&next_index);
            let window_sem = Arc::clone(&window_sem);
            let tx = tx.clone();
            let scope = transfer_scope.clone();
            let active_dc = Arc::clone(&active_dc);
            let tracker = tracker.clone_handle();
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
                        fetch_chunk_with_dc(
                            &client, &reference, idx, len, &guard, config, &active_dc,
                        )
                        .await?,
                    );
                    tracker.record(len);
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
            while let Ok((extra_idx, extra_chunk, extra_permit)) = rx.try_recv() {
                pending.insert(extra_idx, (extra_chunk, extra_permit));
            }
            while let Some((chunk, permit)) = pending.remove(&next_needed) {
                if writer_tx
                    .send(WriterMsg::Chunk(chunk, permit))
                    .await
                    .is_err()
                {
                    window_sem.close();
                    drop(pending);
                    drop(rx);
                    drop(writer_tx);
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    let err = match writer_handle.await {
                        Ok(Err(error)) => error,
                        _ => Error::Storage,
                    };
                    return Err(err);
                }
                next_needed += 1;
            }
            if worker_error.is_some() {
                break;
            }
        }
        if let Some(error) = worker_error {
            window_sem.close();
            drop(pending);
            drop(rx);
            drop(writer_tx);
            set.abort_all();
            while set.join_next().await.is_some() {}
            let _ = writer_handle.await;
            return Err(error);
        }
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    window_sem.close();
                    drop(pending);
                    drop(rx);
                    drop(writer_tx);
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    let _ = writer_handle.await;
                    return Err(error);
                }
                Err(_) => {
                    window_sem.close();
                    drop(pending);
                    drop(rx);
                    drop(writer_tx);
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    let _ = writer_handle.await;
                    return Err(Error::Transport);
                }
            }
        }
        if next_needed != total_chunks {
            drop(writer_tx);
            let _ = writer_handle.await;
            return Err(Error::Media);
        }
        if writer_tx.send(WriterMsg::Finish).await.is_err() {
            drop(writer_tx);
            let err = match writer_handle.await {
                Ok(Err(error)) => error,
                _ => Error::Storage,
            };
            return Err(err);
        }
        drop(writer_tx);
        return writer_handle.await.map_err(|_| Error::Storage)?;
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
    let tracker = super::progress::ProgressTracker::new(
        super::progress::TransferDirection::Download,
        expected as u64,
        total_chunks,
    );
    let first =
        Zeroizing::new(fetch_chunk_with_retry(client, &target, 0, first_len, guard, config).await?);
    buffer[..first_len].copy_from_slice(&first);
    tracker.record(first_len);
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
        let tracker = tracker.clone_handle();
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
                tracker.record(len);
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
#[path = "download_tests.rs"]
mod tests;
