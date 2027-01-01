//! Bounded pure-Rust audio metadata extraction for M4A (`moov/udta/meta/ilst`)
//! and Ogg Opus/Vorbis (`OpusTags` / `\x03vorbis` + `METADATA_BLOCK_PICTURE`).

use super::{
    AudioMetadata, AudioSniffWant, MAX_COVER_BYTES, MAX_DURATION_SECONDS, MAX_TAG_BYTES,
    audio_flac::{parse_flac_picture, parse_flac_vorbis_comment},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::io::{Read, Seek, SeekFrom};
use zeroize::Zeroizing;

const MAX_MOOV_BYTES: u64 = 4 * 1024 * 1024;
const MAX_TOP_LEVEL_BOXES: usize = 64;
const MAX_ILST_CHILDREN: usize = 128;
const MAX_OGG_PAGES: usize = 64;
const MAX_OGG_TAIL_BYTES: u64 = 64 * 1024;
const MAX_B64_COVER_BYTES: usize = (MAX_COVER_BYTES / 3 + 2) * 4;

fn read_be_u32(buf: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(buf.get(..4)?.try_into().ok()?))
}

fn read_be_u64(buf: &[u8]) -> Option<u64> {
    Some(u64::from_be_bytes(buf.get(..8)?.try_into().ok()?))
}

fn read_le_u32(buf: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(..4)?.try_into().ok()?))
}

fn read_le_u64(buf: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(buf.get(..8)?.try_into().ok()?))
}

fn read_box_header(slice: &[u8], pos: usize) -> Option<([u8; 4], usize, usize)> {
    let hdr = slice.get(pos..pos.checked_add(8)?)?;
    let size32 = u64::from(read_be_u32(hdr)?);
    let kind: [u8; 4] = hdr[4..8].try_into().ok()?;
    let (total, header_len) = match size32 {
        0 => (slice.len().saturating_sub(pos), 8),
        1 => {
            let ext = slice.get(pos.checked_add(8)?..pos.checked_add(16)?)?;
            let size64 = usize::try_from(read_be_u64(ext)?).ok()?;
            (size64, 16)
        }
        n => (usize::try_from(n).ok()?, 8),
    };
    if total < header_len || pos.checked_add(total)? > slice.len() {
        return None;
    }
    Some((kind, pos + header_len, pos + total))
}

fn read_moov<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    file_size: u64,
) -> Option<Zeroizing<Vec<u8>>> {
    let mut offset = 0u64;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if offset.checked_add(8)? > file_size {
            break;
        }
        reader
            .seek(SeekFrom::Start(start.checked_add(offset)?))
            .ok()?;
        let mut hdr = [0u8; 8];
        reader.read_exact(&mut hdr).ok()?;
        let size32 = u64::from(read_be_u32(&hdr)?);
        let kind = &hdr[4..8];
        let (box_size, hdr_len) = match size32 {
            0 => (file_size.saturating_sub(offset), 8u64),
            1 => {
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext).ok()?;
                (read_be_u64(&ext)?, 16u64)
            }
            n => (n, 8u64),
        };
        if box_size < hdr_len || offset.checked_add(box_size)? > file_size {
            return None;
        }
        if kind == b"moov" {
            let body_len = box_size - hdr_len;
            if body_len == 0 || body_len > MAX_MOOV_BYTES {
                return None;
            }
            let len = usize::try_from(body_len).ok()?;
            let mut buf = Zeroizing::new(vec![0u8; len]);
            reader.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        offset = offset.checked_add(box_size)?;
    }
    None
}

fn parse_ilst_data_atom(atom: &[u8]) -> Option<(u32, &[u8])> {
    let mut pos = 0usize;
    for _ in 0..8 {
        if pos + 8 > atom.len() {
            break;
        }
        let (kind, body_start, next) = read_box_header(atom, pos)?;
        if &kind == b"data" {
            let data_body = atom.get(body_start..next)?;
            if data_body.len() < 8 {
                return None;
            }
            let data_type = read_be_u32(data_body)?;
            return Some((data_type, &data_body[8..]));
        }
        pos = next;
    }
    None
}

/// Extract M4A duration (`mvhd`) and iTunes tags (`moov/udta/meta/ilst`: `©nam`, `©ART`, `covr`).
pub(super) fn parse_m4a<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    file_size: u64,
    want: AudioSniffWant,
    out: &mut AudioMetadata,
) {
    if want.duration {
        let _ = reader.seek(SeekFrom::Start(start));
        if let Some(mp4) = crate::media::mp4::sniff_mp4_metadata_reader(reader, file_size) {
            out.duration = mp4.duration;
        }
    }
    if !want.title && !want.performer && !want.cover {
        return;
    }
    let Some(moov) = read_moov(reader, start, file_size) else {
        return;
    };
    let mut pos = 0usize;
    let mut udta = None;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if pos + 8 > moov.len() {
            break;
        }
        let Some((kind, body_start, next)) = read_box_header(&moov, pos) else {
            break;
        };
        if &kind == b"udta" {
            udta = moov.get(body_start..next);
            break;
        }
        pos = next;
    }
    let Some(udta) = udta else {
        return;
    };
    pos = 0;
    let mut meta = None;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if pos + 8 > udta.len() {
            break;
        }
        let Some((kind, body_start, next)) = read_box_header(udta, pos) else {
            break;
        };
        if &kind == b"meta" {
            // ISO FullBox: skip 4-byte version + flags.
            meta = udta.get(body_start.saturating_add(4)..next);
            break;
        }
        pos = next;
    }
    let Some(meta) = meta else {
        return;
    };
    pos = 0;
    let mut ilst = None;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if pos + 8 > meta.len() {
            break;
        }
        let Some((kind, body_start, next)) = read_box_header(meta, pos) else {
            break;
        };
        if &kind == b"ilst" {
            ilst = meta.get(body_start..next);
            break;
        }
        pos = next;
    }
    let Some(ilst) = ilst else {
        return;
    };
    pos = 0;
    for _ in 0..MAX_ILST_CHILDREN {
        if pos + 8 > ilst.len() {
            break;
        }
        let Some((kind, body_start, next)) = read_box_header(ilst, pos) else {
            break;
        };
        let Some(atom_body) = ilst.get(body_start..next) else {
            break;
        };
        if let Some((data_type, payload)) = parse_ilst_data_atom(atom_body) {
            match &kind {
                b"\xa9nam" if want.title && out.title.is_none() && data_type == 1 => {
                    if let Ok(text) = std::str::from_utf8(payload) {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            out.title = Some(trimmed.to_owned());
                        }
                    }
                }
                b"\xa9ART" if want.performer && out.performer.is_none() && data_type == 1 => {
                    if let Ok(text) = std::str::from_utf8(payload) {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            out.performer = Some(trimmed.to_owned());
                        }
                    }
                }
                b"covr"
                    if want.cover
                        && out.cover_art.is_none()
                        && (data_type == 13 || data_type == 14)
                        && !payload.is_empty()
                        && payload.len() <= MAX_COVER_BYTES =>
                {
                    out.cover_art = Some(payload.to_vec());
                }
                _ => {}
            }
        }
        pos = next;
    }
}

fn read_first_two_ogg_packets<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    file_size: u64,
) -> Option<[Zeroizing<Vec<u8>>; 2]> {
    reader.seek(SeekFrom::Start(start)).ok()?;
    let mut offset = 0u64;
    let mut serial = None;
    let mut packets: Vec<Zeroizing<Vec<u8>>> = Vec::with_capacity(2);
    let mut current = Zeroizing::new(Vec::new());
    let mut total_bytes = 0usize;
    for _ in 0..MAX_OGG_PAGES {
        if packets.len() >= 2 || offset.checked_add(27)? > file_size {
            break;
        }
        let mut hdr = [0u8; 27];
        reader.read_exact(&mut hdr).ok()?;
        if &hdr[..5] != b"OggS\0" {
            return None;
        }
        let flags = hdr[5];
        let page_serial = u32::from_le_bytes([hdr[14], hdr[15], hdr[16], hdr[17]]);
        let seg_count = usize::from(hdr[26]);
        offset = offset.checked_add(27)?;
        if offset.checked_add(seg_count as u64)? > file_size {
            return None;
        }
        let mut lacing = vec![0u8; seg_count];
        reader.read_exact(&mut lacing).ok()?;
        offset = offset.checked_add(seg_count as u64)?;
        let body_len: usize = lacing.iter().map(|&b| usize::from(b)).sum();
        if offset.checked_add(body_len as u64)? > file_size {
            return None;
        }
        if serial.is_none() {
            if flags & 0x02 == 0 {
                return None;
            }
            serial = Some(page_serial);
        }
        if serial != Some(page_serial) {
            offset = offset.checked_add(body_len as u64)?;
            reader
                .seek(SeekFrom::Start(start.checked_add(offset)?))
                .ok()?;
            continue;
        }
        if (flags & 0x01 != 0) == current.is_empty() {
            return None;
        }
        total_bytes = total_bytes.saturating_add(body_len);
        if total_bytes > MAX_TAG_BYTES {
            return None;
        }
        let mut body = Zeroizing::new(vec![0u8; body_len]);
        reader.read_exact(&mut body).ok()?;
        offset = offset.checked_add(body_len as u64)?;
        let mut pos = 0usize;
        for &seg in &lacing {
            let len = usize::from(seg);
            let end = pos.checked_add(len)?;
            current.extend_from_slice(body.get(pos..end)?);
            pos = end;
            if seg < 255 {
                packets.push(std::mem::take(&mut current));
                if packets.len() == 2 {
                    break;
                }
            }
        }
    }
    packets.try_into().ok()
}

fn parse_ogg_picture_comments(block: &[u8], out: &mut AudioMetadata) {
    let Some(vendor_len) = read_le_u32(block) else {
        return;
    };
    let Some(mut pos) = 4usize.checked_add(vendor_len as usize) else {
        return;
    };
    let Some(count_slice) = block.get(pos..) else {
        return;
    };
    let Some(count) = read_le_u32(count_slice) else {
        return;
    };
    pos = match pos.checked_add(4) {
        Some(p) => p,
        None => return,
    };
    let mut fallback: Option<Vec<u8>> = None;
    for _ in 0..count.min(256) {
        let Some(len) = block.get(pos..).and_then(read_le_u32) else {
            break;
        };
        pos = match pos.checked_add(4) {
            Some(p) => p,
            None => break,
        };
        let end = match pos.checked_add(len as usize) {
            Some(e) if e <= block.len() => e,
            _ => break,
        };
        let raw = &block[pos..end];
        pos = end;
        if let Some(eq) = raw.iter().position(|&b| b == b'=')
            && raw[..eq].eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE")
        {
            let encoded = &raw[eq + 1..];
            if encoded.is_empty() || encoded.len() > MAX_B64_COVER_BYTES {
                continue;
            }
            if let Ok(decoded_vec) = STANDARD.decode(encoded) {
                let decoded = Zeroizing::new(decoded_vec);
                if let Some((pic_type, img)) = parse_flac_picture(&decoded)
                    && img.len() <= MAX_COVER_BYTES
                {
                    if pic_type == 3 {
                        out.cover_art = Some(img.to_vec());
                        return;
                    } else if fallback.is_none() {
                        fallback = Some(img.to_vec());
                    }
                }
            }
        }
    }
    if out.cover_art.is_none() {
        out.cover_art = fallback;
    }
}

fn sniff_ogg_tail_duration<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    file_size: u64,
    serial: u32,
    pre_skip: u64,
    sample_rate: u64,
) -> Option<i32> {
    if sample_rate == 0 || file_size < 27 {
        return None;
    }
    let read_len = file_size.min(MAX_OGG_TAIL_BYTES);
    let tail_start = file_size - read_len;
    reader
        .seek(SeekFrom::Start(start.checked_add(tail_start)?))
        .ok()?;
    let mut buf = Zeroizing::new(vec![0u8; usize::try_from(read_len).ok()?]);
    reader.read_exact(&mut buf).ok()?;
    let mut best_granule: Option<u64> = None;
    let mut i = 0usize;
    while i + 27 <= buf.len() {
        if &buf[i..i + 5] == b"OggS\0" {
            // Only use granules from complete page frames. Once framed, skip the
            // payload even for other serials: compressed data may contain OggS.
            let segs = usize::from(buf[i + 26]);
            let table_start = i + 27;
            let table_end = table_start.checked_add(segs)?;
            let Some(lacing) = buf.get(table_start..table_end) else {
                i += 1;
                continue;
            };
            let body_len: usize = lacing.iter().map(|&segment| usize::from(segment)).sum();
            let Some(page_end) = table_end.checked_add(body_len).filter(|&end| end <= buf.len())
            else {
                i += 1;
                continue;
            };
            let page_serial =
                u32::from_le_bytes([buf[i + 14], buf[i + 15], buf[i + 16], buf[i + 17]]);
            if page_serial == serial
                && let Some(granule) = buf.get(i + 6..i + 14).and_then(read_le_u64)
                && granule != u64::MAX
            {
                best_granule = Some(best_granule.map_or(granule, |prev| prev.max(granule)));
            }
            i = page_end;
        } else {
            i += 1;
        }
    }
    let samples = best_granule?.saturating_sub(pre_skip);
    if samples == 0 {
        return None;
    }
    let secs = samples.saturating_add(sample_rate / 2) / sample_rate;
    (secs > 0 && secs <= MAX_DURATION_SECONDS as u64).then_some(secs as i32)
}

/// Extract tags, optional cover art, and tail-granule duration from Ogg Opus or Vorbis audio.
pub(super) fn parse_ogg_audio<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    file_size: u64,
    want: AudioSniffWant,
    out: &mut AudioMetadata,
) {
    let Some([ident, comment]) = read_first_two_ogg_packets(reader, start, file_size) else {
        return;
    };
    let (comment_body, pre_skip, sample_rate) =
        if ident.starts_with(b"OpusHead") && ident.len() >= 12 {
            let Some(body) = comment.strip_prefix(b"OpusTags") else {
                return;
            };
            let pre_skip = u64::from(u16::from_le_bytes([ident[10], ident[11]]));
            (body, pre_skip, 48_000u64)
        } else if ident.starts_with(b"\x01vorbis") && ident.len() >= 16 {
            let Some(body) = comment.strip_prefix(b"\x03vorbis") else {
                return;
            };
            let Some(rate) = ident.get(12..16).and_then(read_le_u32) else {
                return;
            };
            (body, 0u64, u64::from(rate))
        } else {
            return;
        };
    if want.title || want.performer {
        parse_flac_vorbis_comment(comment_body, out);
    }
    if want.cover {
        parse_ogg_picture_comments(comment_body, out);
    }
    if want.duration && out.duration.is_none() {
        let serial = reader
            .seek(SeekFrom::Start(start))
            .ok()
            .and_then(|_| {
                let mut hdr = [0u8; 18];
                reader.read_exact(&mut hdr).ok()?;
                (&hdr[..5] == b"OggS\0")
                    .then(|| u32::from_le_bytes([hdr[14], hdr[15], hdr[16], hdr[17]]))
            })
            .unwrap_or(0);
        out.duration =
            sniff_ogg_tail_duration(reader, start, file_size, serial, pre_skip, sample_rate);
    }
}
