use super::*;
use crate::{media::validate_external_document, storage::Operation};

/// Per-message overrides for zero-upload inline media sends (sticker, geo, venue, contact).
#[derive(Clone, Default)]
pub struct InlineMediaOptions {
    pub reply_to: Option<i64>,
    pub ttl: Option<i32>,
    pub silent: bool,
    pub grouped_id: Option<i64>,
}

/// Per-message overrides for handle-reusing encrypted file forwards.
#[derive(Clone, Default)]
pub struct ForwardFileOptions {
    pub caption: String,
    pub entities: Option<Vec<grammers_tl_types::enums::MessageEntity>>,
    pub reply_to: Option<i64>,
    pub grouped_id: Option<i64>,
    pub ttl: Option<i32>,
    pub silent: bool,
    pub no_webpage: bool,
}

/// Structured venue metadata for `send_venue_with_options`.
#[derive(Clone, Default)]
pub struct Venue {
    pub lat: f64,
    pub long: f64,
    pub title: String,
    pub address: String,
    pub provider: String,
    pub venue_id: String,
}

impl<S: Storage + 'static, T: Transport> SecretChatManager<S, T> {
    async fn send_inline_media(
        &self,
        id: i32,
        media: enums::DecryptedMessageMedia,
        options: InlineMediaOptions,
        encoded_len: usize,
    ) -> Result<i64> {
        if options.ttl.is_some_and(|t| t < 0) {
            return Err(Error::MediaField { field: "ttl" });
        }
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
                silent: options.silent,
                random_id,
                ttl: options.ttl.unwrap_or(chat.ttl),
                message: String::new(),
                media: Some(media),
                entities: None,
                via_bot_name: None,
                reply_to_random_id: options.reply_to,
                grouped_id: options.grouped_id,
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

    /// Send a cloud-hosted `DecryptedMessageMediaExternalDocument` (e.g. a sticker)
    /// directly without re-uploading bytes, matching TDLib's `StickersManager`.
    pub async fn send_external_document(
        &self,
        id: i32,
        document: types::DecryptedMessageMediaExternalDocument,
        reply_to: Option<i64>,
    ) -> Result<i64> {
        self.send_external_document_with_options(
            id,
            document,
            InlineMediaOptions {
                reply_to,
                ..Default::default()
            },
        )
        .await
    }

    /// Send a cloud-hosted `DecryptedMessageMediaExternalDocument` with per-message options.
    pub async fn send_external_document_with_options(
        &self,
        id: i32,
        document: types::DecryptedMessageMediaExternalDocument,
        options: InlineMediaOptions,
    ) -> Result<i64> {
        let _ = validate_external_document(&document)?;
        let encoded_len = document.to_bytes().len().saturating_add(256);
        self.send_inline_media(
            id,
            enums::DecryptedMessageMedia::ExternalDocument(document),
            options,
            encoded_len,
        )
        .await
    }

    /// Send a `DecryptedMessageMediaGeoPoint` map pin with zero file upload.
    pub async fn send_geo_point(
        &self,
        id: i32,
        lat: f64,
        long: f64,
        reply_to: Option<i64>,
    ) -> Result<i64> {
        self.send_geo_point_with_options(
            id,
            lat,
            long,
            InlineMediaOptions {
                reply_to,
                ..Default::default()
            },
        )
        .await
    }

    /// Send a `DecryptedMessageMediaGeoPoint` map pin with per-message options.
    pub async fn send_geo_point_with_options(
        &self,
        id: i32,
        lat: f64,
        long: f64,
        options: InlineMediaOptions,
    ) -> Result<i64> {
        validate_coords(lat, long)?;
        let media: enums::DecryptedMessageMedia =
            types::DecryptedMessageMediaGeoPoint { lat, long }.into();
        let encoded_len = media.to_bytes().len().saturating_add(256);
        self.send_inline_media(id, media, options, encoded_len)
            .await
    }

    /// Send a `DecryptedMessageMediaVenue` map pin with title and address.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_venue(
        &self,
        id: i32,
        lat: f64,
        long: f64,
        title: impl Into<String>,
        address: impl Into<String>,
        provider: impl Into<String>,
        venue_id: impl Into<String>,
        reply_to: Option<i64>,
    ) -> Result<i64> {
        self.send_venue_with_options(
            id,
            Venue {
                lat,
                long,
                title: title.into(),
                address: address.into(),
                provider: provider.into(),
                venue_id: venue_id.into(),
            },
            InlineMediaOptions {
                reply_to,
                ..Default::default()
            },
        )
        .await
    }

    /// Send a `DecryptedMessageMediaVenue` map pin with structured [`Venue`] and per-message options.
    pub async fn send_venue_with_options(
        &self,
        id: i32,
        venue: Venue,
        options: InlineMediaOptions,
    ) -> Result<i64> {
        validate_coords(venue.lat, venue.long)?;
        if venue.title.trim().is_empty() {
            return Err(Error::MediaField { field: "title" });
        }
        if venue.address.trim().is_empty() {
            return Err(Error::MediaField { field: "address" });
        }
        let media: enums::DecryptedMessageMedia = types::DecryptedMessageMediaVenue {
            lat: venue.lat,
            long: venue.long,
            title: venue.title,
            address: venue.address,
            provider: venue.provider,
            venue_id: venue.venue_id,
        }
        .into();
        let encoded_len = media.to_bytes().len().saturating_add(256);
        self.send_inline_media(id, media, options, encoded_len)
            .await
    }

    /// Send a `DecryptedMessageMediaContact` card with zero file upload.
    pub async fn send_contact(
        &self,
        id: i32,
        phone_number: impl Into<String>,
        first_name: impl Into<String>,
        last_name: impl Into<String>,
        user_id: i32,
        reply_to: Option<i64>,
    ) -> Result<i64> {
        self.send_contact_with_options(
            id,
            phone_number,
            first_name,
            last_name,
            user_id,
            InlineMediaOptions {
                reply_to,
                ..Default::default()
            },
        )
        .await
    }

    /// Send a `DecryptedMessageMediaContact` card with per-message options.
    pub async fn send_contact_with_options(
        &self,
        id: i32,
        phone_number: impl Into<String>,
        first_name: impl Into<String>,
        last_name: impl Into<String>,
        user_id: i32,
        options: InlineMediaOptions,
    ) -> Result<i64> {
        let phone_number = phone_number.into();
        let first_name = first_name.into();
        if phone_number.trim().is_empty() {
            return Err(Error::MediaField {
                field: "phone_number",
            });
        }
        if first_name.trim().is_empty() {
            return Err(Error::MediaField {
                field: "first_name",
            });
        }
        let media: enums::DecryptedMessageMedia = types::DecryptedMessageMediaContact {
            phone_number,
            first_name,
            last_name: last_name.into(),
            user_id,
        }
        .into();
        let encoded_len = media.to_bytes().len().saturating_add(256);
        self.send_inline_media(id, media, options, encoded_len)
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
                        crate::storage_file::atomic_write_temp(
                            &target,
                            ".secret-chat-ext-",
                            &bytes,
                            || {
                                if cancelled.load(Ordering::Acquire) {
                                    Err(Error::ManagerStopping)
                                } else {
                                    Ok(())
                                }
                            },
                        )
                    })?
                    .await?
                })
                .await
        })
        .await
    }
}

pub(super) fn validate_coords(lat: f64, long: f64) -> Result<()> {
    if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return Err(Error::MediaField { field: "lat" });
    }
    if !long.is_finite() || !(-180.0..=180.0).contains(&long) {
        return Err(Error::MediaField { field: "long" });
    }
    Ok(())
}

pub(super) fn strip_keys(media: &mut Value) {
    use zeroize::Zeroize;
    if media.get("_").and_then(Value::as_str) == Some("decryptedMessageMediaEmpty") {
        *media = Value::Null;
    } else if let Some(object) = media.as_object_mut() {
        for field in ["key", "iv"] {
            if let Some(Value::String(mut text)) = object.remove(field) {
                text.zeroize();
            }
        }
    }
}

pub(super) fn media_name(media: &enums::DecryptedMessageMedia) -> String {
    if let enums::DecryptedMessageMedia::DocumentLegacyb095434b(document) = media
        && !document.file_name.is_empty()
    {
        return crate::autosave::safe_file_name(&document.file_name);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_document_filename_is_preserved_and_sanitized() {
        let mut document = types::DecryptedMessageMediaDocumentLegacyb095434b {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            file_name: "report.pdf".into(),
            mime_type: "application/pdf".into(),
            size: 16,
            key: vec![8; 32],
            iv: vec![9; 32],
        };
        assert_eq!(media_name(&document.clone().into()), "report.pdf");
        document.file_name = "../reports/report.pdf".into();
        assert_eq!(media_name(&document.clone().into()), "report.pdf");
        document.file_name.clear();
        document.mime_type = "audio/mpeg".into();
        assert_eq!(media_name(&document.into()), "file.mp3");
    }
}
