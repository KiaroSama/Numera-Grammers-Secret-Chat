//! Concurrent batch upload and backpressured save helpers.
use super::*;
use crate::{
    media::{
        FileSource, MediaReference, TransferConfig, document_media, guess_mime, resolve_kind_named,
    },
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
        *slot = sanitized;
        drop(slot);
        let mut limiters = self
            .inner
            .transfer_limiters
            .lock()
            .map_err(|_| Error::Storage)?;
        *limiters = crate::media::TransferLimiters::new(sanitized);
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
            let mut source = self.open_file_source(item.source).await?;
            let mut options = item.options;
            let mime = options
                .mime_type
                .clone()
                .unwrap_or_else(|| guess_mime(&source.name));
            let need_ogg = options.kind.is_none()
                && matches!(mime.as_str(), "audio/ogg" | "audio/opus" | "audio/x-opus");
            let maybe_photo = matches!(options.kind, Some(MediaKind::Photo))
                || (options.kind.is_none() && mime.starts_with("image/") && mime != "image/gif");
            let need_dims = maybe_photo
                && (options.metadata.width.is_none_or(|w| w == 0)
                    || options.metadata.height.is_none_or(|h| h == 0));
            let (src, header) = if need_ogg || need_dims {
                self.peek_file_source(source).await?
            } else {
                (source, Vec::new())
            };
            source = src;
            let kind =
                resolve_kind_named(&source.name, options.kind, &mime, &options.caption, &header)?;
            let mut metadata = std::mem::take(&mut options.metadata);
            if kind == MediaKind::Photo
                && (metadata.width.is_none_or(|w| w == 0) || metadata.height.is_none_or(|h| h == 0))
                && let Some((w, h)) = crate::media::sniff_image_dimensions(&header)
            {
                if metadata.width.is_none_or(|v| v == 0) {
                    metadata.width = Some(w);
                }
                if metadata.height.is_none_or(|v| v == 0) {
                    metadata.height = Some(h);
                }
            }
            if kind == MediaKind::VoiceNote
                && (metadata.duration.is_none_or(|d| d == 0) || metadata.waveform.is_none())
            {
                let voice_size = source.size;
                if let Some((duration, waveform)) =
                    crate::ogg::sniff_voice_metadata_reader(source.reader(), voice_size)
                {
                    if metadata.duration.is_none_or(|d| d == 0) {
                        metadata.duration = Some(duration);
                    }
                    metadata.waveform.get_or_insert(waveform);
                }
            }
            let media_size = source.size;
            crate::media::apply_mp4_metadata(kind, &mut metadata, source.reader(), media_size);
            crate::media::apply_audio_metadata(kind, &mut metadata, source.reader(), media_size);
            #[cfg(feature = "desktop-export")]
            if kind == MediaKind::Photo
                && metadata.thumbnail.is_none()
                && source.size > 0
                && source.size <= 10 * 1024 * 1024
            {
                use std::io::Read;
                let mut bytes = Vec::with_capacity(usize::try_from(source.size).unwrap_or(0));
                if source
                    .reader()
                    .take(10 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .is_ok()
                {
                    crate::media::thumb::auto_photo_metadata(&bytes, &mut metadata);
                }
                let _ = source.rewind();
            }
            metadata.validate(kind)?;
            let chat = self.sendable(id)?;
            if crate::framing::outgoing_layer(chat.capability_layer) < 143
                && source.size >= 1u64 << 31
            {
                return Err(Error::Media);
            }
            prepared.push((source, options, mime, kind, metadata));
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
                let timeout_bytes = source.size;
                let (key, uploaded, source) = manager
                    .with_file_timeout_operation(
                        Some(id),
                        runtime::WorkKind::File,
                        timeout_bytes,
                        0,
                        async {
                            manager.check_witness(id, witness)?;
                            manager.protocol(|p| p.admit(Some(id), Operation::File, 0))?;
                            let key = FileKey::generate()?;
                            let uploaded =
                                manager.inner.transport.upload(&mut source, &key).await?;
                            Ok((key, uploaded, source))
                        },
                    )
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
            self.check_witness(id, witness)?;
            self.retry_pending_locked(id).await?;
            self.rekey_if_due(id, witness.0).await?;
            let chat = self.sendable(id)?;
            let media = document_media(crate::media::DocumentMediaInput {
                kind,
                name: &source.name,
                mime: &mime,
                size: source.size,
                layer: crate::framing::outgoing_layer(chat.capability_layer),
                key: &key,
                caption: &options.caption,
                metadata: &metadata,
            })?;
            let random_id = crate::crypto::random_id()?;
            let message = types::DecryptedMessage {
                no_webpage: false,
                silent: false,
                random_id,
                ttl: chat.ttl,
                message: options.caption,
                media: Some(media),
                entities: None,
                via_bot_name: None,
                reply_to_random_id: options.reply_to,
                grouped_id: options.grouped_id,
            };
            let effect = self
                .protocol(|p| p.prepare_message(id, message.into(), Some(uploaded.to_bytes())))?;
            runtime::note_pending(
                Arc::as_ptr(&self.inner) as usize,
                effect.chat_id,
                effect.outgoing.random_id,
            );
            self.save_sent_file(id, random_id, &effect.outgoing.body, source)
                .await;
            self.transmit(effect, witness.0).await?;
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
