//! Bounded concurrent native uploads with retry/`FLOOD_WAIT` and per-RPC auth checks.
use super::{
    SourceReader,
    config::{current_transfer_config, current_upload_part_semaphore},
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
    sync::Mutex,
    task::JoinSet,
};

pub(crate) const PART_SIZE: usize = 512 * 1024;
const BIG_FILE_SIZE: usize = 10 * 1024 * 1024;

struct Parts<S> {
    reader: S,
    remaining: usize,
    next: i32,
    checksum: Md5,
}

pub(super) async fn upload(
    client: &Client,
    source: &mut SourceReader,
    key: &FileKey,
    guard: TransferGuard,
) -> Result<tl::enums::InputEncryptedFile> {
    let config = current_transfer_config();
    let reader = source.encrypting_reader(key.clone())?;
    let size = usize::try_from(reader.size).map_err(|_| Error::Media)?;
    let total = i32::try_from(size.div_ceil(PART_SIZE)).map_err(|_| Error::Capacity)?;
    let big = size > BIG_FILE_SIZE;
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|_| Error::Randomness)?;
    let id = i64::from_le_bytes(random);
    let parts = Arc::new(Mutex::new(Parts {
        reader,
        remaining: size,
        next: 0,
        checksum: Md5::new(),
    }));
    // Dispatch part 0 sequentially first so an authorization/binding change on
    // the initial RPC aborts before fanning out concurrent workers.
    if !upload_one_part(client, &parts, &guard, config, id, total, big).await? {
        guard()?;
    } else if total > 1 {
        let workers = (total as usize - 1).min(config.upload_workers);
        let mut set = JoinSet::new();
        for _ in 0..workers {
            let client = client.clone();
            let parts = Arc::clone(&parts);
            let guard = Arc::clone(&guard);
            set.spawn(async move {
                while upload_one_part(&client, &parts, &guard, config, id, total, big).await? {}
                Ok::<(), Error>(())
            });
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
    }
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
        let parts = Arc::into_inner(parts).ok_or(Error::Transport)?;
        tl::types::InputEncryptedFileUploaded {
            id,
            parts: total,
            md5_checksum: hex::encode(parts.into_inner().checksum.finalize()),
            key_fingerprint,
        }
        .into()
    })
}

async fn upload_one_part<S: AsyncRead + Unpin>(
    client: &Client,
    parts: &Mutex<Parts<S>>,
    guard: &TransferGuard,
    config: super::TransferConfig,
    file_id: i64,
    file_total_parts: i32,
    big: bool,
) -> Result<bool> {
    let _global_permit = match current_upload_part_semaphore() {
        Some(sem) => Some(sem.acquire_owned().await.map_err(|_| Error::Paused)?),
        None => None,
    };
    let (file_part, bytes) = {
        let mut parts = parts.lock().await;
        guard()?;
        if parts.remaining == 0 {
            return Ok(false);
        }
        let mut bytes = vec![0; parts.remaining.min(PART_SIZE)];
        let read = parts.reader.read_exact(&mut bytes).await;
        guard()?;
        read.map_err(|_| Error::Transport)?;
        let part = parts.next;
        parts.next += 1;
        parts.remaining -= bytes.len();
        if !big {
            parts.checksum.update(&bytes);
        }
        (part, bytes)
    };
    let ok = invoke_part_with_retry(
        guard,
        config,
        || {
            let bytes = bytes.clone();
            async move {
                if big {
                    client
                        .invoke(&tl::functions::upload::SaveBigFilePart {
                            file_id,
                            file_part,
                            file_total_parts,
                            bytes,
                        })
                        .await
                } else {
                    client
                        .invoke(&tl::functions::upload::SaveFilePart {
                            file_id,
                            file_part,
                            bytes,
                        })
                        .await
                }
            }
        },
        |accepted| *accepted,
    )
    .await?;
    if !ok {
        return Err(Error::Transport);
    }
    Ok(true)
}
