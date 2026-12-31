//! Pure-Rust bounded ISOBMFF MP4 box sniffing for duration and video dimensions.
use super::{MediaKind, Metadata};
use std::io::{Read, Seek, SeekFrom};

const MAX_TOP_LEVEL_BOXES: usize = 64;
const MAX_MOOV_BYTES: usize = 4 * 1024 * 1024;
const MAX_DIMENSION: i32 = 32_768;

/// Duration (rounded seconds) and pixel dimensions extracted from an MP4 `moov` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mp4Metadata {
    pub duration: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

/// Inspect MP4 bytes in memory without decoding media streams.
pub fn sniff_mp4_metadata(bytes: &[u8]) -> Option<Mp4Metadata> {
    let mut cursor = std::io::Cursor::new(bytes);
    sniff_mp4_metadata_reader(&mut cursor, bytes.len() as u64)
}

/// Walk up to 64 top-level MP4 boxes, skipping `mdat` via seek, reading `moov` up to `4 MiB`,
/// and always rewinding `reader` back to its starting offset before returning.
pub fn sniff_mp4_metadata_reader(
    reader: &mut (impl Read + Seek + ?Sized),
    size: u64,
) -> Option<Mp4Metadata> {
    let start = reader.stream_position().ok()?;
    let result = scan_mp4_boxes(reader, start, size);
    let _ = reader.seek(SeekFrom::Start(start));
    result
}

/// Fill omitted or zero `duration`, `width`, and `height` fields on MP4-compatible media kinds.
pub(crate) fn apply_mp4_metadata(
    kind: MediaKind,
    metadata: &mut Metadata,
    reader: &mut (impl Read + Seek + ?Sized),
    size: u64,
) {
    if !matches!(
        kind,
        MediaKind::Video | MediaKind::VideoNote | MediaKind::Animation
    ) {
        return;
    }
    let need_duration = metadata.duration.is_none_or(|d| d == 0);
    let need_width = metadata.width.is_none_or(|w| w == 0);
    let need_height = metadata.height.is_none_or(|h| h == 0);
    if !(need_duration || need_width || need_height) {
        return;
    }
    if let Some(info) = sniff_mp4_metadata_reader(reader, size) {
        if need_duration && let Some(duration) = info.duration {
            metadata.duration = Some(duration);
        }
        if need_width && let Some(width) = info.width {
            metadata.width = Some(width);
        }
        if need_height && let Some(height) = info.height {
            metadata.height = Some(height);
        }
    }
}

fn scan_mp4_boxes(
    reader: &mut (impl Read + Seek + ?Sized),
    start: u64,
    size: u64,
) -> Option<Mp4Metadata> {
    let mut offset = 0u64;
    let mut saw_ftyp = false;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if offset.saturating_add(8) > size {
            break;
        }
        reader
            .seek(SeekFrom::Start(start.checked_add(offset)?))
            .ok()?;
        let mut hdr = [0u8; 8];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let short_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = match short_size {
            0 => (size.checked_sub(offset)?, 8u64),
            1 => {
                if offset.saturating_add(16) > size {
                    return None;
                }
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext).ok()?;
                (u64::from_be_bytes(ext), 16u64)
            }
            n => (u64::from(n), 8u64),
        };
        if box_size < header_len || offset.saturating_add(box_size) > size {
            return None;
        }
        if &box_type == b"ftyp" {
            saw_ftyp = true;
        } else if &box_type == b"moov" {
            let payload_len = box_size.checked_sub(header_len)?;
            if payload_len == 0 || payload_len > MAX_MOOV_BYTES as u64 {
                return None;
            }
            let len = usize::try_from(payload_len).ok()?;
            let mut moov = zeroize::Zeroizing::new(vec![0u8; len]);
            reader.read_exact(&mut moov).ok()?;
            let parsed = parse_moov(&moov);
            if parsed.duration.is_some() || parsed.width.is_some() || parsed.height.is_some() {
                return Some(parsed);
            }
            return None;
        }
        offset = offset.checked_add(box_size)?;
    }
    let _ = saw_ftyp;
    None
}

fn parse_moov(moov: &[u8]) -> Mp4Metadata {
    let mut info = Mp4Metadata::default();
    let mut fallback_dims: Option<(i32, i32)> = None;
    for (box_type, payload) in iter_boxes(moov) {
        if &box_type == b"mvhd" && info.duration.is_none() {
            info.duration = parse_mvhd_duration(payload);
        } else if &box_type == b"trak" && (info.width.is_none() || info.height.is_none()) {
            let mut is_video = false;
            let mut dims = None;
            for (child_type, child_payload) in iter_boxes(payload) {
                if &child_type == b"tkhd" {
                    dims = parse_tkhd_dimensions(child_payload);
                } else if &child_type == b"mdia" {
                    for (mdia_type, mdia_payload) in iter_boxes(mdia_payload_bytes(child_payload)) {
                        if &mdia_type == b"hdlr"
                            && mdia_payload.len() >= 12
                            && &mdia_payload[8..12] == b"vide"
                        {
                            is_video = true;
                        }
                    }
                }
            }
            if let Some((w, h)) = dims {
                if is_video {
                    info.width = Some(w);
                    info.height = Some(h);
                } else if fallback_dims.is_none() {
                    fallback_dims = Some((w, h));
                }
            }
        }
    }
    if info.width.is_none()
        && let Some((w, h)) = fallback_dims
    {
        info.width = Some(w);
        info.height = Some(h);
    }
    info
}

fn mdia_payload_bytes(data: &[u8]) -> &[u8] {
    data
}

fn iter_boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        let hdr = data.get(pos..pos.checked_add(8)?)?;
        let short_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = match short_size {
            0 => (data.len().checked_sub(pos)?, 8usize),
            1 => {
                let ext = data.get(pos.checked_add(8)?..pos.checked_add(16)?)?;
                let large = u64::from_be_bytes(ext.try_into().ok()?);
                (usize::try_from(large).ok()?, 16usize)
            }
            n => (usize::try_from(n).ok()?, 8usize),
        };
        if box_size < header_len {
            return None;
        }
        let end = pos.checked_add(box_size)?;
        let payload = data.get(pos.checked_add(header_len)?..end)?;
        pos = end;
        Some((box_type, payload))
    })
}

fn parse_mvhd_duration(payload: &[u8]) -> Option<i32> {
    let version = *payload.first()?;
    let (timescale, duration): (u64, u64) = match version {
        0 => {
            if payload.len() < 20 {
                return None;
            }
            let ts = u32::from_be_bytes(payload[12..16].try_into().ok()?);
            let dur = u32::from_be_bytes(payload[16..20].try_into().ok()?);
            if dur == u32::MAX {
                return None;
            }
            (u64::from(ts), u64::from(dur))
        }
        1 => {
            if payload.len() < 32 {
                return None;
            }
            let ts = u32::from_be_bytes(payload[20..24].try_into().ok()?);
            let dur = u64::from_be_bytes(payload[24..32].try_into().ok()?);
            if dur == u64::MAX {
                return None;
            }
            (u64::from(ts), dur)
        }
        _ => return None,
    };
    if timescale == 0 || duration == 0 {
        return None;
    }
    let ts = u128::from(timescale);
    let rounded = (u128::from(duration).saturating_add(ts / 2)) / ts;
    let secs = rounded.clamp(1, crate::media::audio::MAX_DURATION_SECONDS as u128);
    i32::try_from(secs).ok()
}

fn parse_tkhd_dimensions(payload: &[u8]) -> Option<(i32, i32)> {
    let version = *payload.first()?;
    let (matrix_off, w_off, h_off) = match version {
        0 => (40usize, 76usize, 80usize),
        1 => (52usize, 88usize, 92usize),
        _ => return None,
    };
    if payload.len() < h_off + 4 {
        return None;
    }
    let w_fixed = u32::from_be_bytes(payload[w_off..w_off + 4].try_into().ok()?);
    let h_fixed = u32::from_be_bytes(payload[h_off..h_off + 4].try_into().ok()?);
    let mut w = i32::try_from(w_fixed >> 16).ok()?;
    let mut h = i32::try_from(h_fixed >> 16).ok()?;
    // 90° / 270° rotation matrix has a == 0, d == 0 and non-zero b, c.
    let a = i32::from_be_bytes(payload[matrix_off..matrix_off + 4].try_into().ok()?);
    let b = i32::from_be_bytes(payload[matrix_off + 4..matrix_off + 8].try_into().ok()?);
    let c = i32::from_be_bytes(payload[matrix_off + 12..matrix_off + 16].try_into().ok()?);
    let d = i32::from_be_bytes(payload[matrix_off + 16..matrix_off + 20].try_into().ok()?);
    if a == 0 && d == 0 && b != 0 && c != 0 {
        std::mem::swap(&mut w, &mut h);
    }
    if (1..=MAX_DIMENSION).contains(&w) && (1..=MAX_DIMENSION).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let len = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        out
    }

    fn make_mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut p = vec![0u8; 100];
        p[12..16].copy_from_slice(&timescale.to_be_bytes());
        p[16..20].copy_from_slice(&duration.to_be_bytes());
        make_box(b"mvhd", &p)
    }

    fn make_mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
        let mut p = vec![0u8; 112];
        p[0] = 1;
        p[20..24].copy_from_slice(&timescale.to_be_bytes());
        p[24..32].copy_from_slice(&duration.to_be_bytes());
        make_box(b"mvhd", &p)
    }

    fn make_tkhd_v0(w: u32, h: u32) -> Vec<u8> {
        let mut p = vec![0u8; 84];
        p[76..80].copy_from_slice(&(w << 16).to_be_bytes());
        p[80..84].copy_from_slice(&(h << 16).to_be_bytes());
        make_box(b"tkhd", &p)
    }

    fn make_tkhd_v1(w: u32, h: u32) -> Vec<u8> {
        let mut p = vec![0u8; 96];
        p[0] = 1;
        p[88..92].copy_from_slice(&(w << 16).to_be_bytes());
        p[92..96].copy_from_slice(&(h << 16).to_be_bytes());
        make_box(b"tkhd", &p)
    }

    #[test]
    fn sniffs_v0_v1_and_eof_moov_mp4_metadata() {
        // v0 with ftyp + mdat skipped + moov
        let mut v0 = make_box(b"ftyp", b"isom\0\0\x02\0isom");
        v0.extend_from_slice(&make_box(b"mdat", &[0xAA; 64]));
        let mut moov0 = make_mvhd_v0(1000, 12_600);
        // Audio track (0x0) must be skipped in favor of video track (480x480).
        moov0.extend_from_slice(&make_box(b"trak", &make_tkhd_v0(0, 0)));
        moov0.extend_from_slice(&make_box(b"trak", &make_tkhd_v0(480, 480)));
        v0.extend_from_slice(&make_box(b"moov", &moov0));
        let mut cur = std::io::Cursor::new(v0.as_slice());
        assert_eq!(
            sniff_mp4_metadata_reader(&mut cur, v0.len() as u64),
            Some(Mp4Metadata {
                duration: Some(13),
                width: Some(480),
                height: Some(480),
            })
        );
        assert_eq!(cur.position(), 0);

        // v1 with 64-bit largesize box and EOF-sized moov (size == 0)
        let mut v1 = Vec::new();
        let ftyp_payload = b"mp42\0\0\0\0";
        v1.extend_from_slice(&1u32.to_be_bytes());
        v1.extend_from_slice(b"ftyp");
        v1.extend_from_slice(&(16u64 + ftyp_payload.len() as u64).to_be_bytes());
        v1.extend_from_slice(ftyp_payload);
        let mut moov1 = make_mvhd_v1(90_000, 90_000 * 5);
        moov1.extend_from_slice(&make_box(b"trak", &make_tkhd_v1(720, 1280)));
        v1.extend_from_slice(&0u32.to_be_bytes());
        v1.extend_from_slice(b"moov");
        v1.extend_from_slice(&moov1);
        assert_eq!(
            sniff_mp4_metadata(&v1),
            Some(Mp4Metadata {
                duration: Some(5),
                width: Some(720),
                height: Some(1280),
            })
        );
    }

    #[test]
    fn rejects_invalid_and_oversized_mp4_boxes() {
        assert_eq!(sniff_mp4_metadata(b"not an mp4"), None);
        // Box claiming size < header length (4 < 8)
        let mut bad = vec![0, 0, 0, 4];
        bad.extend_from_slice(b"ftyp");
        assert_eq!(sniff_mp4_metadata(&bad), None);
        // Oversized moov header exceeding MAX_MOOV_BYTES
        let mut huge = Vec::new();
        let claimed = (MAX_MOOV_BYTES + 100) as u32;
        huge.extend_from_slice(&claimed.to_be_bytes());
        huge.extend_from_slice(b"moov");
        huge.resize(16, 0);
        assert_eq!(sniff_mp4_metadata(&huge), None);
        // Truncated box extending beyond total length
        let mut truncated = 1000u32.to_be_bytes().to_vec();
        truncated.extend_from_slice(b"moov");
        assert_eq!(sniff_mp4_metadata(&truncated), None);
        // Zero-duration mvhd and invalid dimensions
        let mut empty_moov = make_mvhd_v0(1000, 0);
        empty_moov.extend_from_slice(&make_box(b"trak", &make_tkhd_v0(40_000, 480)));
        let empty = make_box(b"moov", &empty_moov);
        assert_eq!(sniff_mp4_metadata(&empty), None);
    }
}
