//! Best-effort Android-safe inline thumbnails under `auto-thumbs` (pure-Rust `image`).
//! Official Telegram Android (`DrKLO/Telegram` `SecretChatHelper.java`) drops
//! `DecryptedMessageMediaPhoto` cached thumbnails above `6000` bytes or `100x100`,
//! and other encrypted media thumbnails above `20000` bytes or `320x320`.
use crate::media::Metadata;
use image::{DynamicImage, ImageFormat, imageops::FilterType};
use std::io::Cursor;

const MAX_INPUT_BYTES: usize = 10 * 1024 * 1024;
const MAX_DECODE_DIM: u32 = 8192;
const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ANDROID_PHOTO_DIM: u32 = 100;
const TARGET_PHOTO_DIM: u32 = 90;
const MAX_ANDROID_PHOTO_THUMB_BYTES: usize = 6000;
const MAX_ANDROID_MEDIA_DIM: u32 = 320;
const TARGET_MEDIA_DIM: u32 = 320;
const MAX_ANDROID_MEDIA_THUMB_BYTES: usize = 20_000;

fn decode_bounded_image(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);
    reader.decode().ok()
}

fn flatten_to_rgb8(scaled: &DynamicImage) -> image::RgbImage {
    let rgba = scaled.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (dst, src) in rgb.pixels_mut().zip(rgba.pixels()) {
        let a = u16::from(src[3]);
        if a == 255 {
            *dst = image::Rgb([src[0], src[1], src[2]]);
        } else {
            let inv = 255u16 - a;
            let r = ((u16::from(src[0]) * a + 255 * inv) + 127) / 255;
            let g = ((u16::from(src[1]) * a + 255 * inv) + 127) / 255;
            let b = ((u16::from(src[2]) * a + 255 * inv) + 127) / 255;
            *dst = image::Rgb([r as u8, g as u8, b as u8]);
        }
    }
    rgb
}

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
    let wrapped = if scaled.color().has_alpha() {
        DynamicImage::ImageRgb8(flatten_to_rgb8(&scaled))
    } else {
        DynamicImage::ImageRgb8(scaled.to_rgb8())
    };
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
    let Some(image) = decode_bounded_image(bytes) else {
        return;
    };
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 {
        return;
    }
    if let (Ok(iw), Ok(ih)) = (i32::try_from(w), i32::try_from(h)) {
        if metadata.width.is_none_or(|v| v == 0) {
            metadata.width = Some(iw);
        }
        if metadata.height.is_none_or(|v| v == 0) {
            metadata.height = Some(ih);
        }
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
    let Some(image) = decode_bounded_image(bytes) else {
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

#[cfg(test)]
#[path = "thumb_tests.rs"]
mod tests;
