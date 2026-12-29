//! Best-effort Android-safe inline thumbnails under `desktop-export`.
//! Official Telegram Android (`DrKLO/Telegram` `SecretChatHelper.java`) drops
//! `DecryptedMessageMediaPhoto` cached thumbnails above `6000` bytes or `100x100`,
//! and other encrypted media thumbnails above `20000` bytes or `320x320`.
use crate::media::Metadata;
use image::{DynamicImage, ImageFormat, imageops::FilterType};
use std::io::Cursor;

const MAX_INPUT_BYTES: usize = 10 * 1024 * 1024;
const MAX_ANDROID_PHOTO_DIM: u32 = 100;
const TARGET_PHOTO_DIM: u32 = 90;
const MAX_ANDROID_PHOTO_THUMB_BYTES: usize = 6000;
const MAX_ANDROID_MEDIA_DIM: u32 = 320;
const TARGET_MEDIA_DIM: u32 = 320;
const MAX_ANDROID_MEDIA_THUMB_BYTES: usize = 20_000;

fn encode_jpeg_thumbnail(
    image: DynamicImage,
    target_dim: u32,
    max_dim: u32,
    max_bytes: usize,
) -> Option<(Vec<u8>, (i32, i32))> {
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 {
        return None;
    }
    let scaled = if w > target_dim || h > target_dim {
        image.resize(target_dim, target_dim, FilterType::Triangle)
    } else {
        image
    };
    let (tw, th) = (scaled.width(), scaled.height());
    if tw == 0 || th == 0 || tw > max_dim || th > max_dim {
        return None;
    }
    let (itw, ith) = (i32::try_from(tw).ok()?, i32::try_from(th).ok()?);
    let wrapped = DynamicImage::ImageRgb8(scaled.to_rgb8());
    for quality in [70u8, 55u8, 40u8, 25u8] {
        let mut out = Cursor::new(Vec::new());
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        if encoder.encode_image(&wrapped).is_err() {
            let mut fallback = Cursor::new(Vec::new());
            wrapped.write_to(&mut fallback, ImageFormat::Jpeg).ok()?;
            let encoded = fallback.into_inner();
            return (!encoded.is_empty() && encoded.len() <= max_bytes)
                .then_some((encoded, (itw, ith)));
        }
        let encoded = out.into_inner();
        if !encoded.is_empty() && encoded.len() <= max_bytes {
            return Some((encoded, (itw, ith)));
        }
    }
    None
}

/// Best-effort JPEG thumbnail (`<= 90px`, `<= 6000 B`) and dimensions for photos.
/// Leaves caller-supplied values untouched and silently skips undecodable inputs.
pub(crate) fn auto_photo_metadata(bytes: &[u8], metadata: &mut Metadata) {
    if bytes.is_empty() || bytes.len() > MAX_INPUT_BYTES {
        return;
    }
    let Ok(image) = image::load_from_memory(bytes) else {
        return;
    };
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 {
        return;
    }
    if let (Ok(iw), Ok(ih)) = (i32::try_from(w), i32::try_from(h)) {
        metadata.width.get_or_insert(iw);
        metadata.height.get_or_insert(ih);
    }
    if metadata.thumbnail.is_some() || metadata.thumbnail_size.is_some() {
        return;
    }
    if let Some((encoded, size)) = encode_jpeg_thumbnail(
        image,
        TARGET_PHOTO_DIM,
        MAX_ANDROID_PHOTO_DIM,
        MAX_ANDROID_PHOTO_THUMB_BYTES,
    ) {
        metadata.thumbnail = Some(encoded);
        metadata.thumbnail_size = Some(size);
    }
}

/// Best-effort JPEG thumbnail (`<= 320px`, `<= 20000 B`) for embedded audio cover art.
/// Leaves caller-supplied thumbnails untouched and silently skips undecodable inputs.
pub(crate) fn auto_media_thumbnail(bytes: &[u8], metadata: &mut Metadata) {
    if metadata.thumbnail.is_some()
        || metadata.thumbnail_size.is_some()
        || bytes.is_empty()
        || bytes.len() > MAX_INPUT_BYTES
    {
        return;
    }
    let Ok(image) = image::load_from_memory(bytes) else {
        return;
    };
    if let Some((encoded, size)) = encode_jpeg_thumbnail(
        image,
        TARGET_MEDIA_DIM,
        MAX_ANDROID_MEDIA_DIM,
        MAX_ANDROID_MEDIA_THUMB_BYTES,
    ) {
        metadata.thumbnail = Some(encoded);
        metadata.thumbnail_size = Some(size);
    }
}
