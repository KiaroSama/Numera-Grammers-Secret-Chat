use super::*;
use crate::{media::validate_external_document, storage::Operation};
use std::io::Write;

impl<S: Storage + 'static, T: Transport> SecretChatManager<S, T> {
    /// Send a cloud-hosted `DecryptedMessageMediaExternalDocument` (e.g. a sticker)
    /// directly without re-uploading bytes, matching TDLib's `StickersManager`.
    pub async fn send_external_document(
        &self,
        id: i32,
        document: types::DecryptedMessageMediaExternalDocument,
        reply_to: Option<i64>,
    ) -> Result<i64> {
        let _ = validate_external_document(&document)?;
        let encoded_len = document.to_bytes().len().saturating_add(256);
        self.with_payload_operation(Some(id), runtime::WorkKind::File, encoded_len, async {
            self.ensure_binding().await?;
            let witness = self.witness(id)?;
            let order = self.outbound(id)?;
            let _order = order.lock().await;
            let _headroom = self.reserve_headroom(
                id,
                4,
                self.inner.work.policy.map_or(0, |policy| {
                    policy.frame_bytes.saturating_mul(8).saturating_add(16384)
                }),
            )?;
            self.check_witness(id, witness)?;
            self.protocol(|p| p.admit(Some(id), Operation::File, 0))?;
            self.retry_pending_locked(id).await?;
            self.rekey_if_due(id, witness.0).await?;
            let chat = self.sendable(id)?;
            let random_id = crate::crypto::random_id()?;
            let message = types::DecryptedMessage {
                no_webpage: false,
                silent: false,
                random_id,
                ttl: chat.ttl,
                message: String::new(),
                media: Some(enums::DecryptedMessageMedia::ExternalDocument(document)),
                entities: None,
                via_bot_name: None,
                reply_to_random_id: reply_to,
                grouped_id: None,
            };
            let effect = self.protocol(|p| p.prepare_message(id, message.into(), None))?;
            runtime::note_pending(
                Arc::as_ptr(&self.inner) as usize,
                effect.chat_id,
                effect.outgoing.random_id,
            );
            self.save_outgoing(id, &effect.outgoing.body);
            self.transmit(effect, witness.0).await?;
            drop(_order);
            Ok(random_id)
        })
        .await
    }

    /// Download a cloud-hosted `DecryptedMessageMediaExternalDocument` (e.g. a sticker)
    /// into bounded RAM without creating temporary files.
    pub async fn receive_external_document(
        &self,
        id: i32,
        document: &types::DecryptedMessageMediaExternalDocument,
        maximum: usize,
    ) -> Result<Vec<u8>> {
        if maximum == 0
            || self
                .inner
                .work
                .policy
                .is_some_and(|policy| maximum > policy.bytes)
        {
            return Err(Error::MediaField { field: "max_bytes" });
        }
        let declared = validate_external_document(document)?;
        let size = usize::try_from(declared).map_err(|_| Error::Capacity)?;
        if size > maximum {
            return Err(Error::Capacity);
        }
        let amount = size.saturating_mul(2).saturating_add(1024);
        self.with_payload_operation(Some(id), runtime::WorkKind::File, amount, async {
            self.ensure_binding().await?;
            self.sendable(id)?;
            self.protocol(|p| p.admit(Some(id), Operation::File, 0))?;
            self.inner
                .transport
                .download_external_document(document, maximum)
                .await
        })
        .await
    }

    /// Download and atomically save a cloud-hosted `DecryptedMessageMediaExternalDocument`.
    /// Refuses in `StoreMode::Protected`.
    pub async fn save_external_document(
        &self,
        id: i32,
        document: &types::DecryptedMessageMediaExternalDocument,
        path: &Path,
        maximum: usize,
    ) -> Result<PathBuf> {
        if self.protocol(|p| Ok(p.mode()))? == StoreMode::Protected {
            return Err(Error::Paused);
        }
        let bytes = self
            .receive_external_document(id, document, maximum)
            .await?;
        let target = path.to_owned();
        self.with_operation(Some(id), runtime::WorkKind::Persistence, async {
            self.inner
                .archive_io
                .scope(async {
                    crate::media::blocking::spawn(move |cancelled| {
                        if cancelled.load(Ordering::Acquire) {
                            return Err(Error::ManagerStopping);
                        }
                        let absolute = std::path::absolute(&target).map_err(|_| Error::Storage)?;
                        let parent = absolute.parent().ok_or(Error::Storage)?;
                        crate::temporary::cleanup(parent, ".secret-chat-ext-");
                        let mut temp = crate::temporary::create(parent, ".secret-chat-ext-")?;
                        temp.write_all(&bytes).map_err(|_| Error::Storage)?;
                        temp.as_file().sync_all().map_err(|_| Error::Storage)?;
                        if cancelled.load(Ordering::Acquire) {
                            return Err(Error::ManagerStopping);
                        }
                        temp.persist(&absolute).map_err(|_| Error::Storage)?;
                        #[cfg(unix)]
                        std::fs::File::open(parent)
                            .and_then(|f| f.sync_all())
                            .map_err(|_| Error::Storage)?;
                        Ok(absolute)
                    })?
                    .await?
                })
                .await
        })
        .await
    }
}

pub(super) fn strip_keys(media: &mut Value) {
    if media.get("_").and_then(Value::as_str) == Some("decryptedMessageMediaEmpty") {
        *media = Value::Null;
    } else if let Some(object) = media.as_object_mut() {
        object.remove("key");
        object.remove("iv");
    }
}

pub(super) fn media_name(media: &enums::DecryptedMessageMedia) -> String {
    let attrs = match media {
        enums::DecryptedMessageMedia::Document(m) => Some(&m.attributes),
        enums::DecryptedMessageMedia::DocumentLegacy7afe8ae2(m) => Some(&m.attributes),
        _ => None,
    };
    if let Some(attrs) = attrs {
        for attribute in attrs {
            if let enums::DocumentAttribute::Filename(name) = attribute
                && !name.file_name.is_empty()
            {
                return crate::autosave::safe_file_name(&name.file_name);
            }
        }
    }
    let mime = crate::media::file_parts(media)
        .ok()
        .and_then(|p| p.mime_type)
        .unwrap_or_default();
    format!(
        "file{}",
        match mime.as_str() {
            "image/jpeg" => ".jpg",
            "video/mp4" => ".mp4",
            "audio/ogg" => ".ogg",
            "audio/mpeg" => ".mp3",
            _ => ".bin",
        }
    )
}
