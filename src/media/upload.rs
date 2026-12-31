//! Bounded concurrent native uploads with read-ahead encryption pipelining,
//! task-local scope propagation, retry/`FLOOD_WAIT`, and per-RPC auth checks.
use super::{
    SourceReader,
    config::{capture_transfer_scope, current_transfer_config, scope_captured},
    retry::invoke_part_with_retry,
    transfer::TransferGuard,
};
use crate::{
    error::{Error, Result},
    files::FileKey,
};
use grammers_client::Client;
use grammers_tl_types as tl;
use md5::{Digest, Md5};
use std::sync::Arc;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{Mutex, mpsc},
    task::JoinSet,
};

pub(crate) const PART_SIZE: usize = 512 * 1024;
const BIG_FILE_SIZE: usize = 10 * 1024 * 1024;

struct ReadState<S> {
    reader: S,
    remaining: usize,
    next: i32,
    checksum: Md5,
}

impl<S: AsyncRead + Unpin> ReadState<S> {
    async fn next_part(
        &mut self,
        guard: &TransferGuard,
        big: bool,
    ) -> Result<Option<(i32, Vec<u8>)>> {
        guard()?;
        if self.remaining == 0 {
            return Ok(None);
        }
        let mut bytes = vec![0; self.remaining.min(PART_SIZE)];
        let read = self.reader.read_exact(&mut bytes).await;
        guard()?;
        read.map_err(|_| Error::Transport)?;
        let part = self.next;
        self.next += 1;
        self.remaining -= bytes.len();
        if !big {
            self.checksum.update(&bytes);
        }
        Ok(Some((part, bytes)))
    }
}

pub(super) async fn upload(
    client: &Client,
    source: &mut SourceReader,
    key: &FileKey,
    guard: TransferGuard,
) -> Result<tl::enums::InputEncryptedFile> {
    let config = current_transfer_config();
    let transfer_scope = capture_transfer_scope();
    let reader = source.encrypting_reader(key.clone())?;
    let size = usize::try_from(reader.size).map_err(|_| Error::Media)?;
    let total = i32::try_from(size.div_ceil(PART_SIZE)).map_err(|_| Error::Capacity)?;
    let big = size > BIG_FILE_SIZE;
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|_| Error::Randomness)?;
    let id = i64::from_le_bytes(random);
    let tracker = super::progress::ProgressTracker::new(
        super::progress::TransferDirection::Upload,
        size as u64,
        total as usize,
    );
    let mut state = ReadState {
        reader,
        remaining: size,
        next: 0,
        checksum: Md5::new(),
    };

    // Dispatch part 0 sequentially first so an authorization/binding change on
    // the initial RPC aborts before fanning out concurrent workers.
    if let Some((part, bytes)) = state.next_part(&guard, big).await? {
        let part_len = bytes.len();
        send_one_part(
            client,
            &guard,
            PartUploadSpec {
                config,
                file_id: id,
                file_total_parts: total,
                big,
                file_part: part,
                bytes,
            },
        )
        .await?;
        tracker.record(part_len);
    }

    let md5_digest = if total > 1 {
        let workers = (total as usize - 1).min(config.upload_workers);
        let (tx, rx) = mpsc::channel::<Result<(i32, Vec<u8>)>>(workers.max(2));
        let rx = Arc::new(Mutex::new(rx));

        // Pipeline disk read + AES-IGE encryption + sequential MD5 ahead of RPCs
        // so network workers stay saturated and never hold global RPC permits
        // while reading or hashing locally.
        let producer_guard = Arc::clone(&guard);
        let producer = tokio::spawn(scope_captured(transfer_scope.clone(), async move {
            while let Some(part) = match state.next_part(&producer_guard, big).await {
                Ok(part) => part,
                Err(error) => {
                    let _ = tx.send(Err(error.clone())).await;
                    return Err(error);
                }
            } {
                if tx.send(Ok(part)).await.is_err() {
                    return Err(Error::Paused);
                }
            }
            drop(tx);
            Ok((!big).then(|| state.checksum.finalize()))
        }));
        struct AbortOnDrop<T>(Option<tokio::task::JoinHandle<T>>);
        impl<T> Drop for AbortOnDrop<T> {
            fn drop(&mut self) {
                if let Some(handle) = self.0.take() {
                    handle.abort();
                }
            }
        }
        let mut producer = AbortOnDrop(Some(producer));

        let mut set = JoinSet::new();
        for _ in 0..workers {
            let client = client.clone();
            let rx = Arc::clone(&rx);
            let guard = Arc::clone(&guard);
            let scope = transfer_scope.clone();
            let tracker = tracker.clone_handle();
            set.spawn(scope_captured(scope, async move {
                loop {
                    let next = {
                        let mut rx = rx.lock().await;
                        rx.recv().await
                    };
                    let Some(item) = next else {
                        return Ok::<(), Error>(());
                    };
                    let (part, bytes) = item?;
                    let part_len = bytes.len();
                    send_one_part(
                        &client,
                        &guard,
                        PartUploadSpec {
                            config,
                            file_id: id,
                            file_total_parts: total,
                            big,
                            file_part: part,
                            bytes,
                        },
                    )
                    .await?;
                    tracker.record(part_len);
                }
            }));
        }

        let mut first_err: Option<Error> = None;
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    first_err = Some(error);
                    break;
                }
                Err(_) => {
                    first_err = Some(Error::Transport);
                    break;
                }
            }
        }
        if let Some(error) = first_err {
            set.abort_all();
            if let Some(handle) = producer.0.take() {
                handle.abort();
                let _ = handle.await;
            }
            while set.join_next().await.is_some() {}
            return Err(error);
        }
        let Some(handle) = producer.0.take() else {
            return Err(Error::Transport);
        };
        match handle.await {
            Ok(Ok(digest)) => digest,
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(Error::Transport),
        }
    } else {
        (!big).then(|| state.checksum.finalize())
    };

    guard()?;
    let key_fingerprint = key.fingerprint();
    Ok(if big {
        tl::types::InputEncryptedFileBigUploaded {
            id,
            parts: total,
            key_fingerprint,
        }
        .into()
    } else {
        let digest = md5_digest.ok_or(Error::Transport)?;
        tl::types::InputEncryptedFileUploaded {
            id,
            parts: total,
            md5_checksum: hex::encode(digest),
            key_fingerprint,
        }
        .into()
    })
}

struct PartUploadSpec {
    config: super::TransferConfig,
    file_id: i64,
    file_total_parts: i32,
    big: bool,
    file_part: i32,
    bytes: Vec<u8>,
}

async fn send_one_part(client: &Client, guard: &TransferGuard, spec: PartUploadSpec) -> Result<()> {
    let PartUploadSpec {
        config,
        file_id,
        file_total_parts,
        big,
        file_part,
        bytes,
    } = spec;
    enum UploadReq {
        Big(tl::functions::upload::SaveBigFilePart),
        Small(tl::functions::upload::SaveFilePart),
    }
    let req = if big {
        UploadReq::Big(tl::functions::upload::SaveBigFilePart {
            file_id,
            file_part,
            file_total_parts,
            bytes,
        })
    } else {
        UploadReq::Small(tl::functions::upload::SaveFilePart {
            file_id,
            file_part,
            bytes,
        })
    };
    let ok = invoke_part_with_retry(
        guard,
        config,
        || async {
            // Acquire the global slot per attempt so FLOOD_WAIT/retry sleeps never starve siblings.
            let _global_permit =
                match super::config::current_limiters() {
                    Some(limiters) => {
                        let _wait = limiters.enter_upload_wait();
                        match super::config::current_upload_part_semaphore() {
                            Some(sem) => Some(sem.acquire_owned().await.map_err(|_| {
                                grammers_mtsender::InvocationError::Dropped("paused")
                            })?),
                            None => None,
                        }
                    }
                    None => None,
                };
            match &req {
                UploadReq::Big(r) => client.invoke(r).await,
                UploadReq::Small(r) => client.invoke(r).await,
            }
        },
        |accepted| *accepted,
    )
    .await?;
    super::config::note_upload_progress();
    if !ok {
        return Err(Error::Transport);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn read_state_streams_parts_and_matches_md5() {
        let total_len = PART_SIZE + 137;
        let payload: Vec<u8> = (0..total_len).map(|i| (i % 251) as u8).collect();
        let expected_md5 = Md5::digest(&payload);
        let guard: TransferGuard = Arc::new(|| Ok(()));
        let mut state = ReadState {
            reader: Cursor::new(payload.clone()),
            remaining: payload.len(),
            next: 0,
            checksum: Md5::new(),
        };
        let (p0, b0) = state.next_part(&guard, false).await.unwrap().unwrap();
        let (p1, b1) = state.next_part(&guard, false).await.unwrap().unwrap();
        assert!(state.next_part(&guard, false).await.unwrap().is_none());
        assert_eq!((p0, b0.len()), (0, PART_SIZE));
        assert_eq!((p1, b1.len()), (1, 137));
        assert_eq!(state.checksum.finalize(), expected_md5);
    }

    #[tokio::test]
    async fn upload_rejects_denied_guard_and_dropped_client() {
        use grammers_session::storages::MemorySession;
        let grammers_mtsender::SenderPool { handle, .. } =
            grammers_mtsender::SenderPool::new(Arc::new(MemorySession::default()), 123);
        let client = Client::new(handle);
        let key = FileKey::generate().unwrap();
        let mut source = crate::media::FileSource::Bytes {
            data: vec![0xab; 64],
            name: "test.bin".into(),
        }
        .open()
        .unwrap();
        let denied: TransferGuard = Arc::new(|| Err(Error::Authorization));
        assert_eq!(
            upload(&client, &mut source, &key, denied)
                .await
                .unwrap_err(),
            Error::Authorization
        );
        let cfg = super::super::TransferConfig {
            part_retries: 0,
            max_flood_wait_seconds: 0,
            ..Default::default()
        };
        let ok_guard: TransferGuard = Arc::new(|| Ok(()));
        let err = super::super::config::scope_transfer(
            cfg,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            upload(&client, &mut source, &key, ok_guard),
        )
        .await
        .unwrap_err();
        assert_eq!(err, Error::Transport);
    }
}
