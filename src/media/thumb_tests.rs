use super::*;
use image::{RgbImage, RgbaImage};

fn encode_png(image: DynamicImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn noisy_rgb(w: u32, h: u32) -> DynamicImage {
    let mut img = RgbImage::new(w, h);
    let mut seed = 0x1234_5678u32;
    for p in img.pixels_mut() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let r = (seed >> 24) as u8;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let g = (seed >> 24) as u8;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let b = (seed >> 24) as u8;
        *p = image::Rgb([r, g, b]);
    }
    DynamicImage::ImageRgb8(img)
}

#[test]
fn auto_photo_metadata_generates_bounded_thumb_and_preserves_caller_fields() {
    let rgba = DynamicImage::ImageRgba8(RgbaImage::from_fn(240, 120, |x, y| {
        image::Rgba([
            (x % 255) as u8,
            (y % 255) as u8,
            128,
            if x < 120 { 128 } else { 255 },
        ])
    }));
    let png = encode_png(rgba);
    let mut meta = Metadata::default();
    auto_photo_metadata(&png, &mut meta);
    assert_eq!(meta.width, Some(240));
    assert_eq!(meta.height, Some(120));
    let thumb = meta.thumbnail.expect("photo thumb");
    assert!(!thumb.is_empty() && thumb.len() <= MAX_ANDROID_PHOTO_THUMB_BYTES);
    let (tw, th) = meta.thumbnail_size.expect("thumb size");
    assert!(tw <= MAX_ANDROID_PHOTO_DIM as i32 && th <= MAX_ANDROID_PHOTO_DIM as i32);

    // Caller-supplied dimensions and thumbnail must remain untouched.
    let mut preset = Metadata {
        width: Some(11),
        height: Some(22),
        thumbnail: Some(vec![7, 8, 9]),
        thumbnail_size: Some((3, 4)),
        ..Default::default()
    };
    auto_photo_metadata(&png, &mut preset);
    assert_eq!(preset.width, Some(11));
    assert_eq!(preset.height, Some(22));
    assert_eq!(preset.thumbnail.as_deref(), Some([7u8, 8, 9].as_slice()));
    assert_eq!(preset.thumbnail_size, Some((3, 4)));
}

#[test]
fn auto_photo_and_media_reject_empty_corrupt_and_oversized_inputs() {
    let mut meta = Metadata::default();
    auto_photo_metadata(&[], &mut meta);
    auto_photo_metadata(b"not an image", &mut meta);
    assert!(meta.thumbnail.is_none() && meta.width.is_none());

    let oversized = vec![0u8; MAX_INPUT_BYTES + 1];
    auto_photo_metadata(&oversized, &mut meta);
    auto_media_thumbnail(&oversized, &mut meta);
    assert!(meta.thumbnail.is_none());
}

#[test]
fn encode_jpeg_steps_quality_and_caps_overflow() {
    let noisy = noisy_rgb(480, 480);
    // Tiny byte cap forces None after stepping through all quality levels.
    assert!(encode_jpeg_thumbnail(noisy.clone(), 320, 320, 128).is_none());

    let png = encode_png(noisy);
    let mut meta = Metadata::default();
    auto_media_thumbnail(&png, &mut meta);
    let thumb = meta.thumbnail.expect("media cover thumb");
    assert!(!thumb.is_empty() && thumb.len() <= MAX_ANDROID_MEDIA_THUMB_BYTES);
    let (tw, th) = meta.thumbnail_size.expect("cover thumb size");
    assert!(tw <= MAX_ANDROID_MEDIA_DIM as i32 && th <= MAX_ANDROID_MEDIA_DIM as i32);

    // Caller thumbnail prevents auto cover generation.
    let mut preset = Metadata {
        thumbnail: Some(vec![1, 2]),
        ..Default::default()
    };
    auto_media_thumbnail(&png, &mut preset);
    assert_eq!(preset.thumbnail.as_deref(), Some([1u8, 2].as_slice()));
}
