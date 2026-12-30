//! Unified blocking media-source opening, sniffing, auto-thumbnailing, and validation.

use super::*;
use crate::media::MediaKind;
#[cfg(feature = "desktop-export")]
use std::io::Read;

pub(super) struct PreparedMedia {
    pub source: SourceReader,
    pub options: SendFileOptions,
    pub mime: String,
    pub kind: MediaKind,
    pub metadata: Metadata,
}

pub(super) fn options_payload_charge(options: &SendFileOptions) -> usize {
    options
        .caption
        .len()
        .saturating_add(options.metadata.thumbnail.as_ref().map_or(0, Vec::len))
        .saturating_add(options.metadata.waveform.as_ref().map_or(0, Vec::len))
        .saturating_add(options.metadata.title.as_ref().map_or(0, String::len))
        .saturating_add(options.metadata.performer.as_ref().map_or(0, String::len))
        .saturating_add(options.metadata.sticker_alt.as_ref().map_or(0, String::len))
        .saturating_add(options.mime_type.as_ref().map_or(0, String::len))
        .saturating_add(1024)
}

impl<S: Storage + 'static, T: Transport> SecretChatManager<S, T> {
    /// Open, sniff, auto-populate metadata/thumbnails, and validate on the blocking pool.
    pub(super) async fn prepare_media_source(
        &self,
        id: i32,
        source: FileSource,
        mut options: SendFileOptions,
    ) -> Result<PreparedMedia> {
        let prepared = self
            .inner
            .archive_io
            .scope(async {
                crate::media::blocking::spawn(move |cancelled| {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(Error::ManagerStopping);
                    }
                    let mut source = source.open()?;
                    let mime = options
                        .mime_type
                        .clone()
                        .unwrap_or_else(|| guess_mime(&source.name));
                    let need_ogg = options.kind.is_none() && crate::media::is_ogg_voice_mime(&mime);
                    let maybe_photo = matches!(options.kind, Some(MediaKind::Photo))
                        || (options.kind.is_none()
                            && mime.starts_with("image/")
                            && mime != "image/gif");
                    let need_dims = maybe_photo
                        && (options.metadata.width.is_none_or(|w| w == 0)
                            || options.metadata.height.is_none_or(|h| h == 0));
                    let header = if need_ogg || need_dims {
                        source.peek()?
                    } else {
                        Vec::new()
                    };
                    let kind = resolve_kind_named(
                        &source.name,
                        options.kind,
                        &mime,
                        &options.caption,
                        &header,
                    )?;
                    let mut metadata = std::mem::take(&mut options.metadata);
                    if kind == MediaKind::Photo
                        && (metadata.width.is_none_or(|w| w == 0)
                            || metadata.height.is_none_or(|h| h == 0))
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
                    crate::media::apply_mp4_metadata(
                        kind,
                        &mut metadata,
                        source.reader(),
                        media_size,
                    );
                    crate::media::apply_audio_metadata(
                        kind,
                        &mut metadata,
                        source.reader(),
                        media_size,
                    );
                    #[cfg(feature = "desktop-export")]
                    if kind == MediaKind::Photo
                        && metadata.thumbnail.is_none()
                        && source.size > 0
                        && source.size <= 10 * 1024 * 1024
                    {
                        let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(
                            usize::try_from(source.size).unwrap_or(0),
                        ));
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
                    Ok(PreparedMedia {
                        source,
                        options,
                        mime,
                        kind,
                        metadata,
                    })
                })?
                .await?
            })
            .await?;
        let chat = self.sendable(id)?;
        if crate::framing::outgoing_layer(chat.capability_layer) < 143
            && prepared.source.size >= 1u64 << 31
        {
            return Err(Error::Media);
        }
        Ok(prepared)
    }
}
