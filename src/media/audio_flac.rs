//! Bounded FLAC metadata block parser (`STREAMINFO`, `VORBIS_COMMENT`, `PICTURE`).
use super::{AudioMetadata, AudioSniffWant, MAX_COVER_BYTES, MAX_DURATION_SECONDS, MAX_TAG_BYTES};
use std::io::{Read, Seek, SeekFrom};
use zeroize::Zeroizing;

const MAX_FLAC_METADATA_BLOCKS: usize = 128;
const MAX_FLAC_TOTAL_READ: usize = 8 * 1024 * 1024;

pub(super) fn parse_flac<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    file_size: u64,
    want: AudioSniffWant,
    out: &mut AudioMetadata,
) {
    let mut pos = 4u64;
    let mut front_cover = !want.cover;
    let mut fallback_cover: Option<Vec<u8>> = None;
    let mut blocks_seen = 0usize;
    let mut bytes_read = 0usize;
    loop {
        if blocks_seen >= MAX_FLAC_METADATA_BLOCKS || bytes_read >= MAX_FLAC_TOTAL_READ {
            break;
        }
        if !want.duration && !want.title && !want.performer && front_cover {
            break;
        }
        if (!want.duration || out.duration.is_some())
            && (!want.title || out.title.is_some())
            && (!want.performer || out.performer.is_some())
            && front_cover
        {
            break;
        }
        blocks_seen += 1;
        let Some(hdr_end) = pos.checked_add(4) else {
            break;
        };
        if hdr_end > file_size {
            break;
        }
        let Some(seek_pos) = start.checked_add(pos) else {
            break;
        };
        if reader.seek(SeekFrom::Start(seek_pos)).is_err() {
            break;
        }
        let mut hdr = [0u8; 4];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = hdr[0] & 0x80 != 0;
        let block_type = hdr[0] & 0x7F;
        let len = (usize::from(hdr[1]) << 16) | (usize::from(hdr[2]) << 8) | usize::from(hdr[3]);
        pos = hdr_end;
        let Some(next) = pos.checked_add(len as u64) else {
            break;
        };
        if next > file_size {
            break;
        }
        let want_block = match block_type {
            0 => want.duration && out.duration.is_none(),
            4 => (want.title && out.title.is_none()) || (want.performer && out.performer.is_none()),
            6 => !front_cover,
            _ => false,
        };
        if want_block
            && len <= MAX_TAG_BYTES
            && bytes_read.saturating_add(len) <= MAX_FLAC_TOTAL_READ
        {
            bytes_read = bytes_read.saturating_add(len);
            let mut block = Zeroizing::new(vec![0u8; len]);
            if reader.read_exact(&mut block).is_ok() {
                match block_type {
                    0 => parse_flac_streaminfo(&block, out),
                    4 => parse_flac_vorbis_comment(&block, out),
                    6 => {
                        if let Some((pic_type, img)) = parse_flac_picture(&block)
                            && img.len() <= MAX_COVER_BYTES
                        {
                            if pic_type == 3 {
                                out.cover_art = Some(img.to_vec());
                                front_cover = true;
                            } else if fallback_cover.is_none() {
                                fallback_cover = Some(img.to_vec());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        pos = next;
        if is_last {
            break;
        }
    }
    if out.cover_art.is_none() {
        out.cover_art = fallback_cover;
    }
}

fn parse_flac_streaminfo(block: &[u8], out: &mut AudioMetadata) {
    if block.len() < 18 {
        return;
    }
    let sample_rate =
        (u32::from(block[10]) << 12) | (u32::from(block[11]) << 4) | (u32::from(block[12]) >> 4);
    let total_samples = (u64::from(block[13] & 0x0F) << 32)
        | (u64::from(block[14]) << 24)
        | (u64::from(block[15]) << 16)
        | (u64::from(block[16]) << 8)
        | u64::from(block[17]);
    if sample_rate > 0 && total_samples > 0 {
        let sr = u64::from(sample_rate);
        let secs = total_samples.saturating_add(sr / 2) / sr;
        if secs > 0 && secs <= MAX_DURATION_SECONDS as u64 {
            out.duration = Some(secs as i32);
        }
    }
}

pub(super) fn parse_flac_vorbis_comment(block: &[u8], out: &mut AudioMetadata) {
    let mut pos = 0usize;
    let Some(vendor_len) = read_le_u32(block, &mut pos) else {
        return;
    };
    pos = match pos.checked_add(vendor_len as usize) {
        Some(p) if p <= block.len() => p,
        _ => return,
    };
    let Some(count) = read_le_u32(block, &mut pos) else {
        return;
    };
    for _ in 0..count.min(256) {
        let Some(len) = read_le_u32(block, &mut pos) else {
            break;
        };
        let end = match pos.checked_add(len as usize) {
            Some(e) if e <= block.len() => e,
            _ => break,
        };
        if let Ok(entry) = std::str::from_utf8(&block[pos..end])
            && let Some((key, val)) = entry.split_once('=')
        {
            let val = val.trim();
            if !val.is_empty() {
                if key.eq_ignore_ascii_case("title") && out.title.is_none() {
                    out.title = Some(val.to_owned());
                } else if key.eq_ignore_ascii_case("artist") && out.performer.is_none() {
                    out.performer = Some(val.to_owned());
                }
            }
        }
        pos = end;
    }
}

pub(super) fn parse_flac_picture(block: &[u8]) -> Option<(u32, &[u8])> {
    let mut pos = 0usize;
    let pic_type = read_be_u32(block, &mut pos)?;
    let mime_len = read_be_u32(block, &mut pos)? as usize;
    let mime_end = pos.checked_add(mime_len)?;
    if block.get(pos..mime_end)? == b"-->" {
        return None;
    }
    pos = mime_end;
    let desc_len = read_be_u32(block, &mut pos)? as usize;
    pos = pos.checked_add(desc_len)?.checked_add(16)?;
    let data_len = read_be_u32(block, &mut pos)? as usize;
    let img = block.get(pos..pos.checked_add(data_len)?)?;
    (!img.is_empty()).then_some((pic_type, img))
}

fn read_le_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    let end = pos.checked_add(4)?;
    let s = buf.get(*pos..end)?;
    *pos = end;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_be_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    let end = pos.checked_add(4)?;
    let s = buf.get(*pos..end)?;
    *pos = end;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}
