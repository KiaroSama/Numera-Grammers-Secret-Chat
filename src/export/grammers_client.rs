//! Same-client export transport. The caller supplies the authorized client and owns its runner.
use super::{
    error::ExportError,
    fetch_client::*,
    fetch_files::LazyFile,
    model::{FileLocation, kind},
    tl_value::{request_args, to_value},
};
use grammers_client::{Client, InvocationError};
use grammers_tl_types::{self as tl, RemoteCall, Serializable};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
#[derive(Clone)]
pub struct GrammersExportClient {
    client: Client,
    chunk_size: i32,
}
impl GrammersExportClient {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            chunk_size: DEFAULT_EXPORT_CHUNK_SIZE,
        }
    }

    /// Override the `upload.getFile` chunk size (clamped to valid 4 KiB..=512 KiB powers/multiples).
    pub fn with_chunk_size(mut self, chunk_size: i32) -> Self {
        if (4 * 1024..=DEFAULT_EXPORT_CHUNK_SIZE).contains(&chunk_size)
            && chunk_size % (4 * 1024) == 0
        {
            self.chunk_size = chunk_size;
        }
        self
    }
    pub fn client(&self) -> &Client {
        &self.client
    }
    async fn invoke<R: RemoteCall>(&self, scope: &RequestScope, request: &R) -> FetchResult<Value>
    where
        R::Return: Serialize,
    {
        let mut call = SerializedCall::<R::Return> {
            bytes: request.to_bytes(),
            marker: std::marker::PhantomData,
        };
        if let Some(range) = &scope.range {
            let range = tl::enums::MessageRange::Range(decode::<tl::types::MessageRange>(range)?);
            call.bytes = tl::functions::InvokeWithMessagesRange {
                range,
                query: SerializedCall::<R::Return> {
                    bytes: call.bytes,
                    marker: std::marker::PhantomData,
                },
            }
            .to_bytes();
        }
        if let Some(takeout_id) = scope.takeout {
            call.bytes = tl::functions::InvokeWithTakeout {
                takeout_id,
                query: SerializedCall::<R::Return> {
                    bytes: call.bytes,
                    marker: std::marker::PhantomData,
                },
            }
            .to_bytes();
        }
        let response = self.client.invoke(&call).await.map_err(error)?;
        to_value(&response).map_err(|_| ExportError::InvalidRecord.into())
    }
}
struct SerializedCall<T> {
    bytes: Vec<u8>,
    marker: std::marker::PhantomData<T>,
}
// A cancelled borrowed download must discard its attempt even if the caller
// keeps the LazyFile for a later retry.
struct DownloadAttempt<'a>(&'a mut LazyFile);
impl Drop for DownloadAttempt<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}
impl<T> Serializable for SerializedCall<T> {
    fn serialize(&self, sink: &mut impl FnMut(&[u8])) {
        sink(&self.bytes)
    }
}
impl<T: tl::Deserializable> RemoteCall for SerializedCall<T> {
    type Return = T;
}

fn decode<T: DeserializeOwned>(value: &Value) -> FetchResult<T> {
    serde_json::from_value(request_args(value)).map_err(|_| ExportError::InvalidOptions.into())
}
fn error(e: InvocationError) -> FetchError {
    match e {
        InvocationError::Rpc(e) => FetchError::Rpc {
            code: e.code,
            kind: if e.name == "TAKEOUT_INIT_DELAY" {
                "TakeoutInitDelayError".into()
            } else {
                "RPCError".into()
            },
            name: e.name,
        },
        _ => FetchError::Transport,
    }
}
impl ExportClient for GrammersExportClient {
    fn request<'a>(
        &'a self,
        scope: RequestScope,
        request: Value,
    ) -> BoxFuture<'a, FetchResult<Value>> {
        Box::pin(async move {
            macro_rules! call {
                ($ty:ty) => {{
                    let call = decode::<$ty>(&request)?;
                    self.invoke(&scope, &call).await
                }};
            }
            match kind(&request) {
                "users.GetUsers" => call!(tl::functions::users::GetUsers),
                "help.GetCountriesList" => call!(tl::functions::help::GetCountriesList),
                "account.InitTakeoutSession" => call!(tl::functions::account::InitTakeoutSession),
                "account.FinishTakeoutSession" => {
                    call!(tl::functions::account::FinishTakeoutSession)
                }
                "messages.GetSplitRanges" => call!(tl::functions::messages::GetSplitRanges),
                "messages.GetChats" => call!(tl::functions::messages::GetChats),
                "channels.GetChannels" => call!(tl::functions::channels::GetChannels),
                "channels.GetFullChannel" => call!(tl::functions::channels::GetFullChannel),
                "messages.GetHistory" => call!(tl::functions::messages::GetHistory),
                "messages.Search" => call!(tl::functions::messages::Search),
                "messages.GetMessages" => call!(tl::functions::messages::GetMessages),
                "channels.GetMessages" => call!(tl::functions::channels::GetMessages),
                "messages.GetRichMessage" => call!(tl::functions::messages::GetRichMessage),
                "messages.GetCustomEmojiDocuments" => {
                    call!(tl::functions::messages::GetCustomEmojiDocuments)
                }
                _ => Err(ExportError::Unsupported.into()),
            }
        })
    }
    fn download<'a>(
        &'a self,
        location: &'a FileLocation,
        size: u64,
        target: &'a mut LazyFile,
    ) -> BoxFuture<'a, FetchResult<()>> {
        Box::pin(async move {
            target.begin_staged()?;
            let attempt = DownloadAttempt(target);
            self.download_chunks(location, size, attempt.0).await?;
            attempt.0.finish()?;
            Ok(())
        })
    }
}
const DEFAULT_EXPORT_CHUNK_SIZE: i32 = 512 * 1024;
const EXPORT_CONCURRENCY: usize = 4;

impl GrammersExportClient {
    async fn fetch_chunk(
        client: &Client,
        raw: &tl::enums::InputFileLocation,
        offset: i64,
        chunk_size: i32,
        dc_id: &mut i32,
    ) -> FetchResult<Vec<u8>> {
        let mut migrations = 0;
        let mut imported_dcs = std::collections::BTreeSet::new();
        loop {
            let result = client
                .invoke_in_dc(
                    *dc_id,
                    &tl::functions::upload::GetFile {
                        precise: true,
                        cdn_supported: false,
                        location: raw.clone(),
                        offset,
                        limit: chunk_size,
                    },
                )
                .await;
            let result = match result {
                Ok(result) => result,
                Err(InvocationError::Rpc(rpc))
                    if rpc.name == "FILE_MIGRATE" && rpc.value.is_some() && migrations < 3 =>
                {
                    *dc_id = i32::try_from(rpc.value.ok_or(ExportError::InvalidRecord)?)
                        .map_err(|_| ExportError::InvalidRecord)?;
                    migrations += 1;
                    continue;
                }
                Err(InvocationError::Rpc(rpc))
                    if rpc.name == "AUTH_KEY_UNREGISTERED" && imported_dcs.insert(*dc_id) =>
                {
                    client.copy_auth_to_dc(*dc_id).await.map_err(error)?;
                    continue;
                }
                Err(failure) => return Err(error(failure)),
            };
            let tl::enums::upload::File::File(file) = result else {
                return Err(ExportError::Unsupported.into());
            };
            return Ok(file.bytes);
        }
    }

    async fn download_chunks(
        &self,
        location: &FileLocation,
        size: u64,
        target: &mut LazyFile,
    ) -> FetchResult<()> {
        let raw: tl::enums::InputFileLocation = decode(&location.data)?;
        let chunk_size_i32 = self.chunk_size;
        let chunk_size = chunk_size_i32 as u64;
        if size > super::settings::MAX_FILE_SIZE {
            return Err(ExportError::InvalidRecord.into());
        }
        let mut dc_id = location.dc_id;
        // Fetch chunk 0 first so FILE_MIGRATE and reference errors resolve before fan-out.
        let first = Self::fetch_chunk(&self.client, &raw, 0, chunk_size_i32, &mut dc_id).await?;
        let first_len = u64::try_from(first.len()).map_err(|_| ExportError::InvalidRecord)?;
        if first_len > chunk_size
            || (size != 0 && first_len > size)
            || (size != 0 && first_len < chunk_size && first_len != size)
        {
            return Err(ExportError::InvalidRecord.into());
        }
        target.write(&first)?;
        if first_len < chunk_size || (size != 0 && first_len == size) {
            return Ok(());
        }

        // Parallel bounded fetch when total size is known; sequential fallback when size == 0.
        if size > chunk_size {
            use std::{
                collections::BTreeMap,
                sync::atomic::{AtomicI32, AtomicU64, Ordering},
            };
            let total_chunks = size.div_ceil(chunk_size);
            let workers = usize::try_from(total_chunks - 1)
                .unwrap_or(EXPORT_CONCURRENCY)
                .min(EXPORT_CONCURRENCY);
            let next_chunk = std::sync::Arc::new(AtomicU64::new(1));
            let active_dc = std::sync::Arc::new(AtomicI32::new(dc_id));
            let window = std::sync::Arc::new(tokio::sync::Semaphore::new(EXPORT_CONCURRENCY * 2));
            let (tx, mut rx) =
                tokio::sync::mpsc::channel::<(u64, Vec<u8>, tokio::sync::OwnedSemaphorePermit)>(
                    EXPORT_CONCURRENCY * 2,
                );
            let mut set = tokio::task::JoinSet::new();
            for _ in 0..workers {
                let client = self.client.clone();
                let raw = raw.clone();
                let next_chunk = std::sync::Arc::clone(&next_chunk);
                let active_dc = std::sync::Arc::clone(&active_dc);
                let window = std::sync::Arc::clone(&window);
                let tx = tx.clone();
                set.spawn(async move {
                    loop {
                        let Ok(permit) = window.clone().acquire_owned().await else {
                            return Ok::<(), FetchError>(());
                        };
                        let idx = next_chunk.fetch_add(1, Ordering::AcqRel);
                        if idx >= total_chunks {
                            drop(permit);
                            return Ok::<(), FetchError>(());
                        }
                        let offset = i64::try_from(
                            idx.checked_mul(chunk_size)
                                .ok_or(ExportError::InvalidRecord)?,
                        )
                        .map_err(|_| ExportError::InvalidRecord)?;
                        let mut local_dc = active_dc.load(Ordering::Acquire);
                        let bytes =
                            Self::fetch_chunk(&client, &raw, offset, chunk_size_i32, &mut local_dc)
                                .await?;
                        active_dc.store(local_dc, Ordering::Release);
                        if tx.send((idx, bytes, permit)).await.is_err() {
                            return Ok(());
                        }
                    }
                });
            }
            drop(tx);
            let mut expected_idx = 1u64;
            let mut written = first_len;
            let mut pending: BTreeMap<u64, (Vec<u8>, tokio::sync::OwnedSemaphorePermit)> =
                BTreeMap::new();
            while expected_idx < total_chunks {
                let item = tokio::select! {
                    recv = rx.recv() => match recv {
                        Some(item) => Some(item),
                        None => break,
                    },
                    joined = set.join_next(), if !set.is_empty() => match joined {
                        Some(Ok(Ok(()))) => None,
                        Some(Ok(Err(err))) => {
                            set.abort_all();
                            return Err(err);
                        }
                        Some(Err(_)) => {
                            set.abort_all();
                            return Err(ExportError::InvalidRecord.into());
                        }
                        None => None,
                    },
                };
                if let Some((idx, bytes, permit)) = item {
                    pending.insert(idx, (bytes, permit));
                }
                while let Some((chunk, _permit)) = pending.remove(&expected_idx) {
                    let received =
                        u64::try_from(chunk.len()).map_err(|_| ExportError::InvalidRecord)?;
                    let next = written
                        .checked_add(received)
                        .ok_or(ExportError::InvalidRecord)?;
                    if received > chunk_size
                        || next > size
                        || (received < chunk_size && next != size)
                    {
                        set.abort_all();
                        return Err(ExportError::InvalidRecord.into());
                    }
                    target.write(&chunk)?;
                    written = next;
                    expected_idx += 1;
                }
            }
            while let Some(joined) = set.join_next().await {
                match joined {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => return Err(err),
                    Err(_) => return Err(ExportError::InvalidRecord.into()),
                }
            }
            if expected_idx != total_chunks || written != size {
                return Err(ExportError::InvalidRecord.into());
            }
            return Ok(());
        }

        let mut offset = i64::try_from(first_len).map_err(|_| ExportError::InvalidRecord)?;
        loop {
            let bytes =
                Self::fetch_chunk(&self.client, &raw, offset, chunk_size_i32, &mut dc_id).await?;
            let received = u64::try_from(bytes.len()).map_err(|_| ExportError::InvalidRecord)?;
            let next = (offset as u64)
                .checked_add(received)
                .ok_or(ExportError::InvalidRecord)?;
            if received > chunk_size || next > super::settings::MAX_FILE_SIZE {
                return Err(ExportError::InvalidRecord.into());
            }
            offset = i64::try_from(next).map_err(|_| ExportError::InvalidRecord)?;
            target.write(&bytes)?;
            if received < chunk_size {
                break;
            }
        }
        Ok(())
    }
}
