//! Non-fail-fast settled batch upload and download helpers preserving `0..N` alignment.
use super::*;
use crate::{
    media::{MediaReference, document_media},
    storage::Operation,
};
use std::sync::Arc;
use tokio::{sync::Semaphore, task::JoinSet};

fn is_chat_fatal(error: &Error) -> bool {
    matches!(
        error,
        Error::Paused
            | Error::ChatClosed { .. }
            | Error::ChatEnded { .. }
            | Error::Authorization
            | Error::ManagerStopping
            | Error::NotRunning
            | Error::IngressUnavailable
    )
}

impl<S: Storage + 'static, T: Transport> SecretChatManager<S, T> {
    /// Upload multiple files concurrently without aborting healthy siblings on per-item errors.
    ///
    /// Returns an outer `Err` only for chat-wide preconditions. Each element in the returned
    /// `Vec` aligns to the input index `0..N`, and successful items are committed and transmitted
    /// in strict relative input order.
    pub async fn send_files_batch_settled(
        &self,
        id: i32,
        items: Vec<BatchFileItem>,
    ) -> Result<Vec<Result<i64>>> {
        let count = items.len();
        if count == 0 {
            return Ok(Vec::new());
        }
        self.sendable(id)?;
        self.ensure_binding().await?;
        let witness = self.witness(id)?;

        if self.protocol(|p| Ok(p.mode()))? == StoreMode::Protected {
            let mut results = Vec::with_capacity(count);
            let mut fatal: Option<Error> = None;
            for item in items {
                if let Some(err) = &fatal {
                    results.push(Err(err.clone()));
                    continue;
                }
                let outcome = self.send_file(id, item.source, item.options).await;
                if let Err(err) = &outcome
                    && is_chat_fatal(err)
                {
                    fatal = Some(err.clone());
                }
                results.push(outcome);
            }
            return Ok(results);
        }

        let config = self.transfer_config();
        let mut results: Vec<Option<Result<i64>>> = (0..count).map(|_| None).collect();

        // Phase 1: prepare every item independently, isolating per-item validation errors.
        let mut prepared = Vec::with_capacity(count);
        for (idx, item) in items.into_iter().enumerate() {
            if item.options.ttl.is_some_and(|t| t < 0) {
                results[idx] = Some(Err(Error::MediaField { field: "ttl" }));
                continue;
            }
            match self
                .prepare_media_source(id, item.source, item.options)
                .await
            {
                Ok(p) => prepared.push((idx, p)),
                Err(err) => {
                    if is_chat_fatal(&err) {
                        for slot in results.iter_mut().skip(idx) {
                            slot.get_or_insert_with(|| Err(err.clone()));
                        }
                        return Ok(results
                            .into_iter()
                            .map(|slot| slot.unwrap_or(Err(Error::InvalidState)))
                            .collect());
                    }
                    results[idx] = Some(Err(err));
                }
            }
        }

        // Phase 2: upload all valid items concurrently; isolate per-item errors.
        let max_parallel = self
            .inner
            .work
            .policy
            .map_or(config.max_concurrent_transfers, |p| {
                config.max_concurrent_transfers.min(p.tasks.max(1))
            });
        let semaphore = Arc::new(Semaphore::new(max_parallel));
        let mut set = JoinSet::new();
        for (idx, mut p) in prepared {
            let manager = self.clone();
            let semaphore = Arc::clone(&semaphore);
            set.spawn(async move {
                let _slot = semaphore.acquire_owned().await.map_err(|_| Error::Paused)?;
                let uploaded = manager
                    .with_file_timeout_operation(Some(id), runtime::WorkKind::File, 0, async {
                        manager.check_witness(id, witness)?;
                        manager.protocol(|p| p.admit(Some(id), Operation::File, 0))?;
                        let key = FileKey::generate()?;
                        let uploaded = manager.inner.transport.upload(&mut p.source, &key).await?;
                        Ok::<_, Error>((key, uploaded, p))
                    })
                    .await;
                Ok::<_, Error>((idx, uploaded))
            });
        }

        let mut uploaded: Vec<
            Option<(
                FileKey,
                grammers_tl_types::enums::InputEncryptedFile,
                prepare::PreparedMedia,
            )>,
        > = (0..count).map(|_| None).collect();
        let mut fatal_upload: Option<Error> = None;
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok((idx, Ok(entry)))) => uploaded[idx] = Some(entry),
                Ok(Ok((idx, Err(err)))) => {
                    let fatal = is_chat_fatal(&err);
                    results[idx] = Some(Err(err.clone()));
                    if fatal {
                        fatal_upload = Some(err);
                        set.abort_all();
                        while set.join_next().await.is_some() {}
                        break;
                    }
                }
                Ok(Err(err)) => {
                    fatal_upload = Some(err);
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    break;
                }
                Err(_) => {
                    fatal_upload = Some(Error::Transport);
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    break;
                }
            }
        }
        if let Some(fatal) = fatal_upload {
            for (idx, slot) in results.iter_mut().enumerate() {
                if slot.is_none() && uploaded[idx].is_none() {
                    *slot = Some(Err(fatal.clone()));
                }
            }
            return Ok(results
                .into_iter()
                .map(|slot| slot.unwrap_or_else(|| Err(fatal.clone())))
                .collect());
        }

        // Phase 3: commit and transmit succeeded uploads in strict relative 0..N order.
        let order = self.outbound(id)?;
        let _order = order.lock().await;
        let mut fatal_commit: Option<Error> = None;
        for idx in 0..count {
            let Some((key, file, p)) = uploaded[idx].take() else {
                continue;
            };
            if let Some(err) = &fatal_commit {
                results[idx] = Some(Err(err.clone()));
                continue;
            }
            let outcome = self
                .with_payload_operation(
                    Some(id),
                    runtime::WorkKind::File,
                    prepare::options_payload_charge(&p.options),
                    async {
                        self.check_witness(id, witness)?;
                        self.retry_pending_locked(id).await?;
                        self.rekey_if_due(id, witness.0).await?;
                        let chat = self.sendable(id)?;
                        let layer = crate::framing::outgoing_layer(chat.capability_layer);
                        let entities = prepare::convert_caption_entities(
                            p.options.entities,
                            &p.options.caption,
                            p.kind,
                            layer,
                        )?;
                        let media = document_media(crate::media::DocumentMediaInput {
                            kind: p.kind,
                            name: &p.source.name,
                            mime: &p.mime,
                            size: p.source.size,
                            layer,
                            key: &key,
                            caption: &p.options.caption,
                            metadata: &p.metadata,
                        })?;
                        let random_id = crate::crypto::random_id()?;
                        let message = types::DecryptedMessage {
                            no_webpage: p.options.no_webpage,
                            silent: p.options.silent,
                            random_id,
                            ttl: p.options.ttl.unwrap_or(chat.ttl),
                            message: p.options.caption,
                            media: Some(media),
                            entities,
                            via_bot_name: None,
                            reply_to_random_id: p.options.reply_to,
                            grouped_id: p.options.grouped_id,
                        };
                        let effect = self.protocol(|pr| {
                            pr.prepare_message(id, message.into(), Some(file.to_bytes()))
                        })?;
                        runtime::note_pending(
                            Arc::as_ptr(&self.inner) as usize,
                            effect.chat_id,
                            effect.outgoing.random_id,
                        );
                        self.save_sent_file(id, random_id, &effect.outgoing.body, p.source)
                            .await;
                        self.transmit(effect, witness.0).await?;
                        Ok(random_id)
                    },
                )
                .await;
            if let Err(err) = &outcome
                && is_chat_fatal(err)
            {
                fatal_commit = Some(err.clone());
            }
            results[idx] = Some(outcome);
        }
        Ok(results
            .into_iter()
            .map(|slot| slot.unwrap_or(Err(Error::InvalidState)))
            .collect())
    }

    /// Download and atomically save multiple files concurrently without aborting healthy siblings.
    ///
    /// Returns a `Vec<Result<PathBuf>>` aligned to the exact input indices `0..N`.
    pub async fn save_files_concurrent_settled(
        &self,
        items: Vec<(MediaReference, PathBuf)>,
    ) -> Vec<Result<PathBuf>> {
        let count = items.len();
        if count == 0 {
            return Vec::new();
        }
        let config = self.transfer_config();
        let max_parallel = self
            .inner
            .work
            .policy
            .map_or(config.max_concurrent_transfers, |p| {
                config.max_concurrent_transfers.min(p.tasks.max(1))
            });
        let semaphore = Arc::new(Semaphore::new(max_parallel));
        let mut set = JoinSet::new();
        for (idx, (reference, path)) in items.into_iter().enumerate() {
            let manager = self.clone();
            let semaphore = Arc::clone(&semaphore);
            set.spawn(async move {
                let _slot = semaphore.acquire_owned().await.map_err(|_| Error::Paused)?;
                let saved = manager.save_file(&reference, &path).await;
                Ok::<_, Error>((idx, saved))
            });
        }
        let mut results: Vec<Option<Result<PathBuf>>> = (0..count).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok((idx, outcome))) => results[idx] = Some(outcome),
                Ok(Err(err)) => {
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    for slot in &mut results {
                        if slot.is_none() {
                            *slot = Some(Err(err.clone()));
                        }
                    }
                    break;
                }
                Err(_) => {
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    for slot in &mut results {
                        if slot.is_none() {
                            *slot = Some(Err(Error::Transport));
                        }
                    }
                    break;
                }
            }
        }
        results
            .into_iter()
            .map(|slot| slot.unwrap_or(Err(Error::InvalidState)))
            .collect()
    }
}
