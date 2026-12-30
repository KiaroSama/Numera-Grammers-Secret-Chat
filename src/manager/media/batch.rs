//! Concurrent batch upload and backpressured save helpers.
use super::*;
use crate::{
    media::{FileSource, MediaReference, TransferConfig, document_media},
    storage::Operation,
};
use std::sync::Arc;
use tokio::{sync::Semaphore, task::JoinSet};

/// One entry in a concurrent secret-chat media batch.
pub struct BatchFileItem {
    pub source: FileSource,
    pub options: SendFileOptions,
}

impl<S: Storage + 'static, T: Transport> SecretChatManager<S, T> {
    /// Return the active [`TransferConfig`] used for uploads, downloads, and batch helpers.
    pub fn transfer_config(&self) -> TransferConfig {
        self.inner
            .transfer_config
            .lock()
            .map(|cfg| *cfg)
            .unwrap_or_default()
            .sanitized()
    }

    /// Update the active [`TransferConfig`], clamping every field to safe operational bounds.
    pub fn set_transfer_config(&self, config: TransferConfig) -> Result<()> {
        let sanitized = config.sanitized();
        let mut slot = self
            .inner
            .transfer_config
            .lock()
            .map_err(|_| Error::Storage)?;
        let prev = *slot;
        *slot = sanitized;
        drop(slot);
        if prev.upload_workers != sanitized.upload_workers
            || prev.download_workers != sanitized.download_workers
        {
            let mut limiters = self
                .inner
                .transfer_limiters
                .lock()
                .map_err(|_| Error::Storage)?;
            let activity = limiters.activity_arc();
            *limiters = crate::media::TransferLimiters::with_activity(sanitized, activity);
        }
        Ok(())
    }

    pub(crate) fn transfer_limiters(&self) -> crate::media::TransferLimiters {
        self.inner
            .transfer_limiters
            .lock()
            .map(|limiters| limiters.clone())
            .unwrap_or_default()
    }

    /// Upload multiple files concurrently (bounded by `max_concurrent_transfers`) outside the
    /// outbound lock, then commit and transmit their messages in strict `0..N` input order.
    pub async fn send_files_batch(&self, id: i32, items: Vec<BatchFileItem>) -> Result<Vec<i64>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        if self.protocol(|p| Ok(p.mode()))? == StoreMode::Protected {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                ids.push(self.send_file(id, item.source, item.options).await?);
            }
            return Ok(ids);
        }
        self.sendable(id)?;
        self.ensure_binding().await?;
        let witness = self.witness(id)?;
        let config = self.transfer_config();

        // Phase 1: open, sniff, and validate every item upfront before starting any upload.
        let mut prepared = Vec::with_capacity(items.len());
        for item in items {
            let p = self
                .prepare_media_source(id, item.source, item.options)
                .await?;
            prepared.push((p.source, p.options, p.mime, p.kind, p.metadata));
        }

        // Phase 2: upload concurrently outside `_order`, bounded by semaphore backpressure.
        let max_parallel = self
            .inner
            .work
            .policy
            .map_or(config.max_concurrent_transfers, |p| {
                config.max_concurrent_transfers.min(p.tasks.max(1))
            });
        let semaphore = Arc::new(Semaphore::new(max_parallel));
        let count = prepared.len();
        let mut set = JoinSet::new();
        for (idx, (mut source, options, mime, kind, metadata)) in prepared.into_iter().enumerate() {
            let manager = self.clone();
            let semaphore = Arc::clone(&semaphore);
            set.spawn(async move {
                let _slot = semaphore.acquire_owned().await.map_err(|_| Error::Paused)?;
                let (key, uploaded, source) = manager
                    .with_file_timeout_operation(Some(id), runtime::WorkKind::File, 0, async {
                        manager.check_witness(id, witness)?;
                        manager.protocol(|p| p.admit(Some(id), Operation::File, 0))?;
                        let key = FileKey::generate()?;
                        let uploaded = manager.inner.transport.upload(&mut source, &key).await?;
                        Ok((key, uploaded, source))
                    })
                    .await?;
                Ok::<_, Error>((idx, source, options, mime, kind, metadata, key, uploaded))
            });
        }
        let mut finished: Vec<Option<_>> = (0..count).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            let entry = match joined {
                Ok(Ok(value)) => value,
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
            };
            let idx = entry.0;
            finished[idx] = Some(entry);
        }

        // Phase 3: commit and transmit strictly in input order `0..N` under `_order`.
        let order = self.outbound(id)?;
        let _order = order.lock().await;
        let mut ids = Vec::with_capacity(count);
        for slot in finished {
            let (_, source, options, mime, kind, metadata, key, uploaded) =
                slot.ok_or(Error::InvalidState)?;
            let item_charge = super::prepare::options_payload_charge(&options);
            let random_id = self
                .with_payload_operation(Some(id), runtime::WorkKind::File, item_charge, async {
                    let _headroom = self.reserve_headroom(
                        id,
                        4,
                        self.inner.work.policy.map_or(0, |policy| {
                            policy.frame_bytes.saturating_mul(8).saturating_add(16384)
                        }),
                    )?;
                    self.check_witness(id, witness)?;
                    self.retry_pending_locked(id).await?;
                    self.rekey_if_due(id, witness.0).await?;
                    let chat = self.sendable(id)?;
                    let layer = crate::framing::outgoing_layer(chat.capability_layer);
                    let entities = prepare::convert_caption_entities(
                        options.entities,
                        &options.caption,
                        kind,
                        layer,
                    )?;
                    let media = document_media(crate::media::DocumentMediaInput {
                        kind,
                        name: &source.name,
                        mime: &mime,
                        size: source.size,
                        layer,
                        key: &key,
                        caption: &options.caption,
                        metadata: &metadata,
                    })?;
                    let random_id = crate::crypto::random_id()?;
                    let message = types::DecryptedMessage {
                        no_webpage: options.no_webpage,
                        silent: options.silent,
                        random_id,
                        ttl: options.ttl.unwrap_or(chat.ttl),
                        message: options.caption,
                        media: Some(media),
                        entities,
                        via_bot_name: None,
                        reply_to_random_id: options.reply_to,
                        grouped_id: options.grouped_id,
                    };
                    let effect = self.protocol(|p| {
                        p.prepare_message(id, message.into(), Some(uploaded.to_bytes()))
                    })?;
                    runtime::note_pending(
                        Arc::as_ptr(&self.inner) as usize,
                        effect.chat_id,
                        effect.outgoing.random_id,
                    );
                    self.save_sent_file(id, random_id, &effect.outgoing.body, source)
                        .await;
                    self.transmit(effect, witness.0).await?;
                    Ok(random_id)
                })
                .await?;
            ids.push(random_id);
        }
        Ok(ids)
    }

    /// Download and atomically save multiple files concurrently under semaphore backpressure,
    /// returning saved paths in exact input order.
    pub async fn save_files_concurrent(
        &self,
        items: Vec<(MediaReference, PathBuf)>,
    ) -> Result<Vec<PathBuf>> {
        if items.is_empty() {
            return Ok(Vec::new());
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
        let count = items.len();
        let mut set = JoinSet::new();
        for (idx, (reference, path)) in items.into_iter().enumerate() {
            let manager = self.clone();
            let semaphore = Arc::clone(&semaphore);
            set.spawn(async move {
                let _slot = semaphore.acquire_owned().await.map_err(|_| Error::Paused)?;
                let saved = manager.save_file(&reference, &path).await?;
                Ok::<_, Error>((idx, saved))
            });
        }
        let mut results: Vec<Option<PathBuf>> = (0..count).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            let (idx, saved) = match joined {
                Ok(Ok(value)) => value,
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
            };
            results[idx] = Some(saved);
        }
        results
            .into_iter()
            .map(|entry| entry.ok_or(Error::InvalidState))
            .collect()
    }
}
