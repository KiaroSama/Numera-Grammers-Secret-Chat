//! Opt-in caller hook for inline JPEG thumbnails on video, video-note, and animation uploads.
use crate::media::MediaKind;
use std::path::Path;

const MAX_PROVIDER_THUMB_BYTES: usize = 20_000;
const MAX_PROVIDER_THUMB_DIM: i32 = 320;

/// Caller-generated JPEG thumbnail bytes and dimensions (validated against Android caps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedThumbnail {
    pub jpeg_bytes: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

/// Optional host hook for generating inline JPEG thumbnails on video, video-note,
/// or animation uploads when the caller omitted `Metadata.thumbnail`.
///
/// Implementations run inside `blocking::spawn` and never receive decrypted secret keys.
pub trait ThumbnailProvider: Send + Sync {
    fn generate(
        &self,
        kind: MediaKind,
        path: Option<&Path>,
        mime: &str,
    ) -> Option<GeneratedThumbnail>;
}

/// Accept only bounded JPEG thumbnails matching official Telegram Android inline caps.
pub(crate) fn validated_thumbnail(thumb: GeneratedThumbnail) -> Option<GeneratedThumbnail> {
    if thumb.jpeg_bytes.len() < 4
        || thumb.jpeg_bytes.len() > MAX_PROVIDER_THUMB_BYTES
        || thumb.jpeg_bytes[0] != 0xFF
        || thumb.jpeg_bytes[1] != 0xD8
        || thumb.jpeg_bytes[2] != 0xFF
        || !(1..=MAX_PROVIDER_THUMB_DIM).contains(&thumb.width)
        || !(1..=MAX_PROVIDER_THUMB_DIM).contains(&thumb.height)
    {
        return None;
    }
    Some(thumb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_jpeg_magic_size_and_dimension_caps() {
        let ok = GeneratedThumbnail {
            jpeg_bytes: vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00],
            width: 160,
            height: 90,
        };
        assert!(validated_thumbnail(ok.clone()).is_some());
        assert!(
            validated_thumbnail(GeneratedThumbnail {
                jpeg_bytes: vec![0x89, 0x50, 0x4E, 0x47],
                ..ok.clone()
            })
            .is_none()
        );
        assert!(
            validated_thumbnail(GeneratedThumbnail {
                jpeg_bytes: {
                    let mut b = vec![0xFF, 0xD8];
                    b.resize(MAX_PROVIDER_THUMB_BYTES + 1, 0);
                    b
                },
                ..ok.clone()
            })
            .is_none()
        );
        assert!(
            validated_thumbnail(GeneratedThumbnail {
                width: MAX_PROVIDER_THUMB_DIM + 1,
                ..ok
            })
            .is_none()
        );
    }
}
