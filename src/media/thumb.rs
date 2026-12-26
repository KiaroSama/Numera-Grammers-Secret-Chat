//! Best-effort Android-safe inline photo thumbnails under `desktop-export`.
//! Official Telegram Android (`DrKLO/Telegram` `SecretChatHelper.java`) drops
//! `DecryptedMessageMediaPhoto` cached thumbnails above `6000` bytes or `100x100`.
use crate::media::Metadata;
use image::{ImageFormat, imageops::FilterType};
use std::io::Cursor;

const MAX_PHOTO_INPUT_BYTES: usize = 10 * 1024 * 1024;
const MAX_ANDROID_THUMB_DIM: u32 = 100;
const TARGET_THUMB_DIM: u32 = 90;
const MAX_ANDROID_PHOTO_THUMB_BYTES: usize = 6000;

/// Best-effort JPEG thumbnail (`<= 90px`, `<= 6000 B`) and dimensions for photos.
/// Leaves caller-supplied values untouched and silently skips undecodable inputs.
pub(crate) fn auto_photo_metadata(bytes: &[u8], metadata: &mut Metadata) {
    if bytes.is_empty() || bytes.len() > MAX_PHOTO_INPUT_BYTES {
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
    let scaled = if w > TARGET_THUMB_DIM || h > TARGET_THUMB_DIM {
        image.resize(TARGET_THUMB_DIM, TARGET_THUMB_DIM, FilterType::Triangle)
    } else {
        image
    };
    let (tw, th) = (scaled.width(), scaled.height());
    if tw == 0 || th == 0 || tw > MAX_ANDROID_THUMB_DIM || th > MAX_ANDROID_THUMB_DIM {
        return;
    }
    let rgb = scaled.to_rgb8();
    let wrapped = image::DynamicImage::ImageRgb8(rgb);
    for quality in [60u8, 40u8, 25u8] {
        let mut out = Cursor::new(Vec::new());
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        if encoder.encode_image(&wrapped).is_err() {
            let _ = wrapped.write_to(&mut out, ImageFormat::Jpeg);
            let encoded = out.into_inner();
            if !encoded.is_empty()
                && encoded.len() <= MAX_ANDROID_PHOTO_THUMB_BYTES
                && let (Ok(itw), Ok(ith)) = (i32::try_from(tw), i32::try_from(th))
            {
                metadata.thumbnail = Some(encoded);
                metadata.thumbnail_size = Some((itw, ith));
            }
            return;
        }
        let encoded = out.into_inner();
        if !encoded.is_empty()
            && encoded.len() <= MAX_ANDROID_PHOTO_THUMB_BYTES
            && let (Ok(itw), Ok(ith)) = (i32::try_from(tw), i32::try_from(th))
        {
            metadata.thumbnail = Some(encoded);
            metadata.thumbnail_size = Some((itw, ith));
            return;
        }
    }
}
