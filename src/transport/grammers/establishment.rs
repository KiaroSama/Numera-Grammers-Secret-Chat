use grammers_client::media::Downloadable;
use grammers_tl_types::functions::upload;

use super::{
    CachedDh, GrammersTransport, cache_error, from_file, msg, peer, rejected, t, tl, wire_id,
};
use crate::{
    errors::SecretChatError,
    transport::{
        BIG_FILE_THRESHOLD, DhConfigData, EncryptedChatWire, EncryptedFileRef, EncryptedFileUpload,
        EstablishmentTransport, MAX_FILE_BYTES, PART_SIZE, Rpc,
    },
};

impl EstablishmentTransport for GrammersTransport {
    fn get_dh_config(&self, version: i32, random_length: i32) -> Rpc<'_, DhConfigData> {
        Box::pin(async move {
            use tl::enums::messages::DhConfig;
            if !(0..=256).contains(&random_length) || version < 0 {
                return Err(rejected(None, "invalid DH config request"));
            }
            let response = self
                .bound(&msg::GetDhConfig {
                    version,
                    random_length,
                })
                .await?;
            let mut cache = self.dh.lock().map_err(|_| cache_error())?;
            let (g, p, version, random) = match response {
                DhConfig::Config(c) => {
                    if c.p.len() == 256
                        && c.version > 0
                        && cache.as_ref().is_none_or(|old| old.version <= c.version)
                    {
                        *cache = Some(CachedDh {
                            version: c.version,
                            g: c.g,
                            p: c.p.clone(),
                        });
                    }
                    (c.g, c.p, c.version, c.random)
                }
                DhConfig::NotModified(c) => {
                    let cached = cache
                        .as_ref()
                        .filter(|cached| cached.version == version)
                        .ok_or_else(|| rejected(None, "server omitted uncached DH parameters"))?;
                    (cached.g, cached.p.clone(), version, c.random)
                }
            };
            if random.len() != random_length as usize {
                return Err(rejected(
                    None,
                    "server returned unexpected DH entropy length",
                ));
            }
            Ok(DhConfigData {
                g,
                p,
                version,
                random,
            })
        })
    }

    fn request_encryption(
        &self,
        peer_user_id: i64,
        access_hash: i64,
        random_id: i32,
        g_a: Vec<u8>,
    ) -> Rpc<'_, EncryptedChatWire> {
        Box::pin(async move {
            let user_id = t::InputUser {
                user_id: peer_user_id,
                access_hash,
            }
            .into();
            let reply = self
                .bound(&msg::RequestEncryption {
                    user_id,
                    random_id,
                    g_a,
                })
                .await?;
            let wire = EncryptedChatWire::from(&reply);
            if let EncryptedChatWire::Waiting {
                chat_id,
                access_hash,
                admin_id,
                participant_id,
                ..
            } = wire
            {
                if (admin_id, participant_id)
                    != (self.core_binding()?.authorization.user_id, peer_user_id)
                {
                    return Err(rejected(
                        Some(i64::from(chat_id)),
                        "requested chat returned unexpected participants",
                    ));
                }
                self.register_chat(chat_id, access_hash)?;
            }
            Ok(wire)
        })
    }

    fn accept_encryption(
        &self,
        chat_id: i32,
        access_hash: i64,
        g_b: Vec<u8>,
        key_fingerprint: i64,
    ) -> Rpc<'_, EncryptedChatWire> {
        Box::pin(async move {
            let peer = peer(chat_id, access_hash);
            let reply = self
                .bound(&msg::AcceptEncryption {
                    peer,
                    g_b,
                    key_fingerprint,
                })
                .await?;
            let wire = EncryptedChatWire::from(&reply);
            if let EncryptedChatWire::Active {
                chat_id: id,
                access_hash: hash,
                participant_id,
                ..
            } = wire
            {
                if (id, hash, participant_id)
                    != (
                        chat_id,
                        access_hash,
                        self.core_binding()?.authorization.user_id,
                    )
                {
                    return Err(rejected(
                        Some(i64::from(chat_id)),
                        "accepted chat returned unexpected binding",
                    ));
                }
                self.register_chat(chat_id, access_hash)?;
            }
            Ok(wire)
        })
    }

    fn discard_encryption(&self, chat_id: i32, delete_history: bool) -> Rpc<'_, bool> {
        Box::pin(async move {
            wire_id(i64::from(chat_id))?;
            let discarded = self
                .bound(&msg::DiscardEncryption {
                    chat_id,
                    delete_history,
                })
                .await?;
            if discarded {
                self.unregister_chat(chat_id);
            }
            Ok(discarded)
        })
    }

    fn send_encrypted_file(
        &self,
        chat_id: i32,
        access_hash: i64,
        random_id: i64,
        data: Vec<u8>,
        file: EncryptedFileUpload,
    ) -> Rpc<'_, i32> {
        use tl::enums::messages::SentEncryptedMessage::SentEncryptedFile;
        Box::pin(async move {
            let key_fingerprint = file.key_fingerprint;
            let file = input_upload(file)?;
            let peer = peer(chat_id, access_hash);
            let reply = self
                .bound(&msg::SendEncryptedFile {
                    silent: false,
                    peer,
                    random_id,
                    data,
                    file,
                })
                .await?;
            match reply {
                SentEncryptedFile(sent)
                    if from_file(&sent.file)
                        .is_some_and(|f| f.key_fingerprint == key_fingerprint) =>
                {
                    Ok(sent.date)
                }
                _ => Err(rejected(
                    Some(i64::from(chat_id)),
                    "server did not confirm the encrypted file",
                )),
            }
        })
    }

    fn send_encrypted_file_reference(
        &self,
        chat_id: i32,
        access_hash: i64,
        random_id: i64,
        data: Vec<u8>,
        file: EncryptedFileRef,
    ) -> Rpc<'_, i32> {
        use tl::enums::messages::SentEncryptedMessage::SentEncryptedFile;
        Box::pin(async move {
            if file.id == 0 {
                return Err(rejected(
                    Some(i64::from(chat_id)),
                    "encrypted file reference id cannot be zero",
                ));
            }
            let key_fingerprint = file.key_fingerprint;
            let peer = peer(chat_id, access_hash);
            let input = tl::enums::InputEncryptedFile::File(t::InputEncryptedFile {
                id: file.id,
                access_hash: file.access_hash,
            });
            let reply = self
                .bound(&msg::SendEncryptedFile {
                    silent: false,
                    peer,
                    random_id,
                    data,
                    file: input,
                })
                .await?;
            match reply {
                SentEncryptedFile(sent)
                    if from_file(&sent.file)
                        .is_some_and(|f| f.key_fingerprint == key_fingerprint) =>
                {
                    Ok(sent.date)
                }
                _ => Err(rejected(
                    Some(i64::from(chat_id)),
                    "server did not confirm the forwarded encrypted file",
                )),
            }
        })
    }

    fn upload_encrypted_bytes(
        &self,
        ciphertext: Vec<u8>,
        key_fingerprint: i32,
    ) -> Rpc<'_, EncryptedFileUpload> {
        Box::pin(async move {
            check_file_size(ciphertext.len() as u64)?;
            self.verified_binding_id().await?;
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(|_| SecretChatError::EntropyUnavailable {
                reason: "could not generate an upload ID".into(),
            })?;
            let id = i64::from_le_bytes(random);
            if id == 0 {
                return Err(rejected(None, "invalid generated upload ID"));
            }
            let is_big = ciphertext.len() > BIG_FILE_THRESHOLD;
            let parts = ciphertext.len().div_ceil(PART_SIZE) as i32;
            let config = crate::media::current_transfer_config();
            let guard: crate::media::TransferGuard = {
                let transport = self.clone();
                std::sync::Arc::new(move || {
                    transport
                        .require_current_key()
                        .map_err(|_| crate::error::Error::Authorization)
                })
            };
            let data = std::sync::Arc::new(ciphertext);
            // Upload part 0 first so binding failures abort before concurrent fan-out.
            let part_args = UploadPartArgs {
                client: &self.client,
                data: &data,
                guard: &guard,
                config,
                file_id: id,
                file_total_parts: parts,
                is_big,
            };
            upload_part_guarded(part_args, 0, None).await?;
            if parts > 1 {
                let total = parts as usize;
                let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(1));
                let workers = (total - 1).min(config.upload_workers);
                let scope = crate::media::capture_transfer_scope();
                let mut set = tokio::task::JoinSet::new();
                for _ in 0..workers {
                    let next = std::sync::Arc::clone(&next);
                    let client = self.client.clone();
                    let data = std::sync::Arc::clone(&data);
                    let guard = std::sync::Arc::clone(&guard);
                    let scope = scope.clone();
                    set.spawn(crate::media::scope_captured(scope, async move {
                        let sem = crate::media::current_upload_part_semaphore();
                        loop {
                            let part = next.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            if part >= total {
                                return Ok::<(), SecretChatError>(());
                            }
                            let args = UploadPartArgs {
                                client: &client,
                                data: &data,
                                guard: &guard,
                                config,
                                file_id: id,
                                file_total_parts: parts,
                                is_big,
                            };
                            upload_part_guarded(args, part, sem.as_deref()).await?;
                        }
                    }));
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
                            return Err(rejected(None, "encrypted upload worker failed"));
                        }
                    }
                }
            }
            let md5_checksum = if is_big {
                String::new()
            } else {
                hex::encode(crate::media::md5_digest(&data))
            };
            Ok(EncryptedFileUpload {
                id,
                parts,
                md5_checksum,
                key_fingerprint,
                is_big,
            })
        })
    }

    fn download_encrypted_bytes(&self, file: &EncryptedFileRef) -> Rpc<'_, Vec<u8>> {
        let file = file.clone();
        Box::pin(async move {
            let total = check_file_size(file.size as u64)?;
            if file.dc_id <= 0 || file.id == 0 {
                return Err(rejected(None, "invalid encrypted file location"));
            }
            self.verified_binding_id().await?;
            let config = crate::media::current_transfer_config();
            let guard: crate::media::TransferGuard = {
                let transport = self.clone();
                std::sync::Arc::new(move || {
                    transport
                        .require_current_key()
                        .map_err(|_| crate::error::Error::Authorization)
                })
            };
            let total_chunks = total.div_ceil(PART_SIZE);
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(total)
                .map_err(|_| rejected(None, "insufficient memory for encrypted file"))?;
            bytes.resize(total, 0);
            let first_len = total.min(PART_SIZE);
            let first = crate::media::fetch_chunk_with_retry(
                &self.client,
                &file,
                0,
                first_len,
                &guard,
                config,
            )
            .await
            .map_err(|_| rejected(None, "encrypted file download failed"))?;
            bytes[..first_len].copy_from_slice(&first);
            if total_chunks > 1 {
                let workers = (total_chunks - 1).min(config.download_workers);
                let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(1));
                let (tx, mut rx) =
                    tokio::sync::mpsc::channel::<(usize, Vec<u8>)>(config.download_workers);
                let mut set = tokio::task::JoinSet::new();
                let scope = crate::media::capture_transfer_scope();
                for _ in 0..workers {
                    let client = self.client.clone();
                    let file = file.clone();
                    let guard = std::sync::Arc::clone(&guard);
                    let next = std::sync::Arc::clone(&next);
                    let tx = tx.clone();
                    let scope = scope.clone();
                    set.spawn(crate::media::scope_captured(scope, async move {
                        loop {
                            let idx = next.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            if idx >= total_chunks {
                                return Ok::<(), SecretChatError>(());
                            }
                            let len = total.saturating_sub(idx * PART_SIZE).min(PART_SIZE);
                            let chunk = crate::media::fetch_chunk_with_retry(
                                &client, &file, idx, len, &guard, config,
                            )
                            .await
                            .map_err(|_| rejected(None, "encrypted file download failed"))?;
                            if tx.send((idx, chunk)).await.is_err() {
                                return Ok(());
                            }
                        }
                    }));
                }
                drop(tx);
                let mut received = 1usize;
                let mut worker_error: Option<SecretChatError> = None;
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
                                    worker_error = Some(rejected(None, "encrypted download worker failed"));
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
                    bytes[start..start + chunk.len()].copy_from_slice(&chunk);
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
                            return Err(rejected(None, "encrypted download worker failed"));
                        }
                    }
                }
                if received != total_chunks {
                    return Err(rejected(None, "encrypted file download was truncated"));
                }
            }
            Ok(bytes)
        })
    }
}

impl Downloadable for EncryptedFileRef {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(
            t::InputEncryptedFileLocation {
                id: self.id,
                access_hash: self.access_hash,
            }
            .into(),
        )
    }

    fn size(&self) -> Option<usize> {
        usize::try_from(self.size).ok()
    }

    fn dc_id(&self) -> Option<i32> {
        Some(self.dc_id)
    }
}

pub(super) fn input_upload(
    file: EncryptedFileUpload,
) -> Result<tl::enums::InputEncryptedFile, SecretChatError> {
    let EncryptedFileUpload {
        id,
        parts,
        md5_checksum,
        key_fingerprint,
        is_big,
    } = file;
    if id == 0 || parts <= 0 {
        return Err(rejected(None, "encrypted upload has no file ID or parts"));
    }
    if is_big {
        return Ok(t::InputEncryptedFileBigUploaded {
            id,
            parts,
            key_fingerprint,
        }
        .into());
    }
    if md5_checksum.len() != 32 || !md5_checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(rejected(
            None,
            "small encrypted upload has an invalid checksum",
        ));
    }
    Ok(t::InputEncryptedFileUploaded {
        id,
        parts,
        md5_checksum,
        key_fingerprint,
    }
    .into())
}

struct UploadPartArgs<'a> {
    client: &'a grammers_client::Client,
    data: &'a [u8],
    guard: &'a crate::media::TransferGuard,
    config: crate::media::TransferConfig,
    file_id: i64,
    file_total_parts: i32,
    is_big: bool,
}

async fn upload_part_guarded(
    args: UploadPartArgs<'_>,
    part: usize,
    sem: Option<&tokio::sync::Semaphore>,
) -> Result<(), SecretChatError> {
    let UploadPartArgs {
        client,
        data,
        guard,
        config,
        file_id,
        file_total_parts,
        is_big,
    } = args;
    let start = part * PART_SIZE;
    let end = (start + PART_SIZE).min(data.len());
    let bytes = data[start..end].to_vec();
    enum UploadReq {
        Big(upload::SaveBigFilePart),
        Small(upload::SaveFilePart),
    }
    let req = if is_big {
        UploadReq::Big(upload::SaveBigFilePart {
            file_id,
            file_part: part as i32,
            file_total_parts,
            bytes,
        })
    } else {
        UploadReq::Small(upload::SaveFilePart {
            file_id,
            file_part: part as i32,
            bytes,
        })
    };
    let ok = crate::media::invoke_part_with_retry(
        guard,
        config,
        || async {
            let _permit = match sem {
                Some(s) => match s.acquire().await {
                    Ok(permit) => Some(permit),
                    Err(_) => {
                        return Err(grammers_client::InvocationError::Dropped(
                            "upload limiter closed",
                        ));
                    }
                },
                None => None,
            };
            match &req {
                UploadReq::Big(r) => client.invoke(r).await,
                UploadReq::Small(r) => client.invoke(r).await,
            }
        },
        |accepted| *accepted,
    )
    .await
    .map_err(|_| rejected(None, "server rejected an encrypted upload part"))?;
    if !ok {
        return Err(rejected(None, "server rejected an encrypted upload part"));
    }
    crate::media::note_upload_progress();
    Ok(())
}

pub(super) fn check_file_size(size: u64) -> Result<usize, SecretChatError> {
    if size == 0 || size > MAX_FILE_BYTES || !size.is_multiple_of(16) {
        return Err(rejected(None, "invalid encrypted file size"));
    }
    usize::try_from(size).map_err(|_| rejected(None, "invalid encrypted file size"))
}
