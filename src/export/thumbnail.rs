//! Image file thumbnails, including the Desktop JPEG and optional baseline paths.
use super::{
    files::{prepare_relative_path, safe_relative_path},
    qt_jpeg::{self, DecodedImageBudget},
};
use crate::storage_file::open_regular_read;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    path::Path,
};

/// Encoded images are bounded independently of decoded geometry and scaler budgets.
pub const MAX_ENCODED_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThumbnailEncoder {
    #[default]
    Desktop,
    Baseline,
}
#[derive(Debug, Clone)]
pub struct ThumbnailOptions<'a> {
    pub image_format: Option<&'a str>,
    pub quality: Option<u8>,
    pub postfix: &'a str,
    pub jpeg_encoder: ThumbnailEncoder,
}
impl Default for ThumbnailOptions<'_> {
    fn default() -> Self {
        Self {
            image_format: None,
            quality: None,
            postfix: "_thumb",
            jpeg_encoder: ThumbnailEncoder::Desktop,
        }
    }
}
pub(super) fn read_encoded(path: &Path) -> Option<Vec<u8>> {
    let file = open_regular_read(path).ok()?;
    if file.metadata().ok()?.len() > MAX_ENCODED_IMAGE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_ENCODED_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_ENCODED_IMAGE_BYTES).then_some(bytes)
}

fn reader(
    bytes: &[u8],
    format: ImageFormat,
    budget: DecodedImageBudget,
) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(image_limits(budget));
    reader
}

fn image_limits(budget: DecodedImageBudget) -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(budget.max_dimension.min(9999));
    limits.max_image_height = Some(budget.max_dimension.min(9999));
    limits.max_alloc = Some(budget.max_decoded_bytes as u64);
    limits
}

pub(super) fn decode_image(
    bytes: &[u8],
    format: ImageFormat,
    budget: DecodedImageBudget,
) -> Option<DynamicImage> {
    let mut decoder = reader(bytes, format, budget).into_decoder().ok()?;
    if !budget.allows_geometry(decoder.dimensions()) {
        return None;
    }
    let mut limits = image_limits(budget);
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    DynamicImage::from_decoder(decoder).ok()
}

pub(super) fn contained_parent(path: &Path, root: &Path) -> bool {
    path.parent()
        .and_then(|parent| parent.canonicalize().ok())
        .is_some_and(|parent| parent.starts_with(root))
}

fn write_thumbnail(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = crate::storage_file::no_follow_options()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(error) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

/// Returns an empty path and zero dimensions on unreadable, oversized, invalid,
/// or unwritable images, matching Desktop's WriteImageThumb failure contract.
pub fn write_image_thumb<F>(
    base: &Path,
    large_path: &str,
    convert_size: F,
    options: &ThumbnailOptions<'_>,
) -> (String, (u32, u32))
where
    F: FnOnce((u32, u32)) -> (u32, u32),
{
    write_image_thumb_with_budget(
        base,
        large_path,
        convert_size,
        options,
        DecodedImageBudget::default(),
    )
}

/// Write an image thumbnail with an explicit decode and resize budget.
pub fn write_image_thumb_with_budget<F>(
    base: &Path,
    large_path: &str,
    convert_size: F,
    options: &ThumbnailOptions<'_>,
    budget: DecodedImageBudget,
) -> (String, (u32, u32))
where
    F: FnOnce((u32, u32)) -> (u32, u32),
{
    let empty = (String::new(), (0, 0));
    if !safe_relative_path(large_path) {
        return empty;
    }
    let source_path = base.join(large_path);
    let Ok(root) = base.canonicalize() else {
        return empty;
    };
    if !contained_parent(&source_path, &root) {
        return empty;
    }
    let Some(source) = read_encoded(&source_path) else {
        return empty;
    };
    let Ok(source_format) = image::guess_format(&source) else {
        return empty;
    };
    let Ok((width, height)) = reader(&source, source_format, budget).into_dimensions() else {
        return empty;
    };
    if !budget.allows_geometry((width, height)) {
        return empty;
    }
    let final_size = convert_size((width, height));
    if !budget.allows_geometry(final_size) {
        return empty;
    }
    let file_start = large_path.rfind('/').map_or(0, |i| i + 1);
    let first_dot = large_path[file_start..].find('.').map(|i| file_start + i);
    let thumb = first_dot.map_or_else(
        || format!("{large_path}{}", options.postfix),
        |i| {
            format!(
                "{}{}{}",
                &large_path[..i],
                options.postfix,
                &large_path[i..]
            )
        },
    );
    if !safe_relative_path(&thumb) {
        return empty;
    }
    if fs::symlink_metadata(base.join(&thumb)).is_ok_and(|m| m.file_type().is_symlink()) {
        return empty;
    }
    let result = prepare_relative_path(base, &thumb);
    let destination = base.join(&result);
    if !contained_parent(&destination, &root) {
        return empty;
    }
    let save_format = match options.image_format {
        None => source_format,
        Some(name) => match name.to_ascii_uppercase().as_str() {
            "JPEG" | "JPG" | "MPO" => ImageFormat::Jpeg,
            "PNG" => ImageFormat::Png,
            "GIF" => ImageFormat::Gif,
            "WEBP" => ImageFormat::WebP,
            "BMP" => ImageFormat::Bmp,
            "TIFF" | "TIF" => ImageFormat::Tiff,
            _ => return empty,
        },
    };
    let bytes = if source_format == ImageFormat::Jpeg
        && save_format == ImageFormat::Jpeg
        && options.jpeg_encoder == ThumbnailEncoder::Desktop
    {
        match qt_jpeg::desktop_thumb_with_budget(&source, final_size, options.quality, budget) {
            Ok(bytes) => bytes,
            Err(_) => return empty,
        }
    } else {
        let source_pixels = u64::from(width) * u64::from(height);
        let target_pixels = u64::from(final_size.0) * u64::from(final_size.1);
        // Triangle resize retains a four-channel f32 vertical intermediate.
        let intermediate = if (width, height) == final_size {
            0
        } else {
            u64::from(width) * u64::from(final_size.1) * 16
        };
        if source_pixels * 16 + target_pixels * 16 + intermediate > budget.max_decoded_bytes as u64
        {
            return empty;
        }
        let Some(mut image) = decode_image(&source, source_format, budget) else {
            return empty;
        };
        if source_format == ImageFormat::Jpeg {
            image = DynamicImage::ImageRgb8(image.into_rgb8());
        }
        if image.dimensions() != final_size {
            image = image.resize_exact(
                final_size.0,
                final_size.1,
                image::imageops::FilterType::Triangle,
            );
        }
        let mut cursor = Cursor::new(Vec::new());
        let encoded = if save_format == ImageFormat::Jpeg {
            let rgb = image.into_rgb8();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut cursor,
                options.quality.unwrap_or(75).min(100),
            );
            encoder.encode_image(&rgb)
        } else {
            image.write_to(&mut cursor, save_format)
        };
        if encoded.is_err() {
            return empty;
        }
        cursor.into_inner()
    };
    if write_thumbnail(&destination, &bytes).is_err() {
        return empty;
    }
    (result, final_size)
}
