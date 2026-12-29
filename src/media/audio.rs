//! Pure-Rust bounded audio metadata and embedded cover-art sniffing
//! (ID3v2.2/2.3/2.4, MP3 Xing/Info/VBRI/CBR duration, FLAC, and MP4/M4A fallback).
use super::{MediaKind, Metadata};
use std::io::{Cursor, Read, Seek, SeekFrom};

const MAX_TAG_BYTES: usize = 4 * 1024 * 1024;
const MAX_COVER_BYTES: usize = 4 * 1024 * 1024;
const MP3_SCAN_LIMIT: usize = 64 * 1024;
const MAX_DURATION_SECONDS: i32 = 86_400 * 30;

/// Metadata extracted from an audio stream without external tools.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioMetadata {
    /// Duration rounded to whole seconds (`> 0`).
    pub duration: Option<i32>,
    /// Track title (`TIT2`, `TT2`, or FLAC `TITLE`).
    pub title: Option<String>,
    /// Track performer/artist (`TPE1`, `TP1`, or FLAC `ARTIST`).
    pub performer: Option<String>,
    /// Raw embedded album cover image bytes (preferring front cover type `3`).
    pub cover_art: Option<Vec<u8>>,
}

impl AudioMetadata {
    fn is_empty(&self) -> bool {
        self.duration.is_none()
            && self.title.is_none()
            && self.performer.is_none()
            && self.cover_art.is_none()
    }
}

/// Extract audio metadata and embedded cover art from an in-memory buffer.
pub fn sniff_audio_metadata(bytes: &[u8]) -> Option<AudioMetadata> {
    let mut cursor = Cursor::new(bytes);
    sniff_audio_metadata_reader(&mut cursor, bytes.len() as u64)
}

/// Extract audio metadata and embedded cover art from a seekable reader using bounded reads.
pub fn sniff_audio_metadata_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    file_size: u64,
) -> Option<AudioMetadata> {
    if file_size == 0 {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut head = [0u8; 10];
    let head_len = read_up_to(reader, &mut head);
    let mut out = AudioMetadata::default();
    let mut audio_start = 0u64;

    if head_len >= 4 && &head[..4] == b"fLaC" {
        parse_flac(reader, file_size, &mut out);
    } else if head_len == 10 && &head[..3] == b"ID3" {
        let major = head[3];
        let flags = head[5];
        if matches!(major, 2..=4)
            && let Some(tag_size) = synchsafe_u32(&head[6..10])
        {
            audio_start = (10u64).saturating_add(u64::from(tag_size));
            if (tag_size as usize) <= MAX_TAG_BYTES && audio_start <= file_size {
                let mut tag = vec![0u8; tag_size as usize];
                if reader.read_exact(&mut tag).is_ok() {
                    parse_id3v2(major, flags, &tag, &mut out);
                }
            }
        }
    }

    if out.duration.is_none() && audio_start < file_size {
        if let Some(d) = sniff_mp3_duration(reader, audio_start, file_size) {
            out.duration = Some(d);
        } else if let Some(mp4) = super::mp4::sniff_mp4_metadata_reader(reader, file_size) {
            out.duration = mp4.duration;
        }
    }
    let _ = reader.seek(SeekFrom::Start(0));
    (!out.is_empty()).then_some(out)
}

/// Auto-populate omitted or zero `MediaKind::Audio` metadata fields from `reader` and rewind.
pub(crate) fn apply_audio_metadata<R: Read + Seek + ?Sized>(
    kind: MediaKind,
    metadata: &mut Metadata,
    reader: &mut R,
    file_size: u64,
) {
    if kind != MediaKind::Audio {
        return;
    }
    let need_duration = metadata.duration.is_none_or(|d| d == 0);
    let need_title = metadata.title.is_none();
    let need_performer = metadata.performer.is_none();
    let need_thumb = metadata.thumbnail.is_none();
    if !need_duration && !need_title && !need_performer && !need_thumb {
        return;
    }
    let sniffed = sniff_audio_metadata_reader(reader, file_size);
    let _ = reader.seek(SeekFrom::Start(0));
    let Some(info) = sniffed else {
        return;
    };
    if need_duration && let Some(d) = info.duration {
        metadata.duration = Some(d);
    }
    if need_title && let Some(t) = info.title {
        metadata.title = Some(t);
    }
    if need_performer && let Some(p) = info.performer {
        metadata.performer = Some(p);
    }
    #[cfg(feature = "desktop-export")]
    if need_thumb && let Some(cover) = info.cover_art {
        super::thumb::auto_media_thumbnail(&cover, metadata);
    }
}

fn read_up_to<R: Read + ?Sized>(reader: &mut R, buf: &mut [u8]) -> usize {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    filled
}

fn synchsafe_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 4 || bytes[..4].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    Some(
        (u32::from(bytes[0]) << 21)
            | (u32::from(bytes[1]) << 14)
            | (u32::from(bytes[2]) << 7)
            | u32::from(bytes[3]),
    )
}

fn deunsync(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        out.push(data[i]);
        if data[i] == 0xFF && data.get(i + 1) == Some(&0x00) {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn decode_id3_text(raw: &[u8]) -> Option<String> {
    let (&encoding, payload) = raw.split_first()?;
    let text = match encoding {
        0 => payload.iter().map(|&b| b as char).collect::<String>(),
        1 => decode_utf16_bom(payload),
        2 => decode_utf16_be(payload),
        3 => String::from_utf8_lossy(payload).into_owned(),
        _ => return None,
    };
    let cleaned = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn decode_utf16_bom(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[..2] == [0xFE, 0xFF] {
        decode_utf16_be(&bytes[2..])
    } else if bytes.len() >= 2 && bytes[..2] == [0xFF, 0xFE] {
        let units = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c));
        char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect()
    } else {
        decode_utf16_be(bytes)
    }
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c));
    char::decode_utf16(units)
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect()
}

fn parse_id3v2(major: u8, flags: u8, raw_tag: &[u8], out: &mut AudioMetadata) {
    let whole_unsync = flags & 0x80 != 0;
    let decoded;
    let tag = if whole_unsync && major < 4 {
        decoded = deunsync(raw_tag);
        decoded.as_slice()
    } else {
        raw_tag
    };
    let mut pos = 0usize;
    if flags & 0x40 != 0 && major >= 3 {
        if pos + 4 > tag.len() {
            return;
        }
        let ext_len = if major == 4 {
            match synchsafe_u32(&tag[pos..pos + 4]) {
                Some(v) => v as usize,
                None => return,
            }
        } else {
            u32::from_be_bytes([tag[pos], tag[pos + 1], tag[pos + 2], tag[pos + 3]]) as usize + 4
        };
        pos = match pos.checked_add(ext_len) {
            Some(next) if next <= tag.len() => next,
            _ => return,
        };
    }

    let mut fallback_cover: Option<Vec<u8>> = None;
    let mut front_cover = false;
    while pos < tag.len() {
        let (frame_id, payload, next_pos, frame_flags_unsync) = if major == 2 {
            if pos + 6 > tag.len() || tag[pos] == 0 {
                break;
            }
            let size = (usize::from(tag[pos + 3]) << 16)
                | (usize::from(tag[pos + 4]) << 8)
                | usize::from(tag[pos + 5]);
            let end = match pos.checked_add(6).and_then(|s| s.checked_add(size)) {
                Some(e) if e <= tag.len() => e,
                _ => break,
            };
            (&tag[pos..pos + 3], &tag[pos + 6..end], end, false)
        } else {
            if pos + 10 > tag.len() || tag[pos] == 0 {
                break;
            }
            let size = if major == 4 {
                match synchsafe_u32(&tag[pos + 4..pos + 8]) {
                    Some(v) => v as usize,
                    None => break,
                }
            } else {
                u32::from_be_bytes([tag[pos + 4], tag[pos + 5], tag[pos + 6], tag[pos + 7]])
                    as usize
            };
            let end = match pos.checked_add(10).and_then(|s| s.checked_add(size)) {
                Some(e) if e <= tag.len() => e,
                _ => break,
            };
            let f_flags = u16::from_be_bytes([tag[pos + 8], tag[pos + 9]]);
            let f_unsync = major == 4 && (whole_unsync || f_flags & 0x0002 != 0);
            (&tag[pos..pos + 4], &tag[pos + 10..end], end, f_unsync)
        };
        pos = next_pos;
        if payload.is_empty() {
            continue;
        }
        let owned;
        let data = if frame_flags_unsync {
            owned = deunsync(payload);
            owned.as_slice()
        } else {
            payload
        };

        match frame_id {
            b"TIT2" | b"TT2" if out.title.is_none() => out.title = decode_id3_text(data),
            b"TPE1" | b"TP1" if out.performer.is_none() => out.performer = decode_id3_text(data),
            b"TLEN" | b"TLE" if out.duration.is_none() => {
                if let Some(ms_str) = decode_id3_text(data)
                    && let Ok(ms) = ms_str.parse::<u64>()
                {
                    let secs = ms.saturating_add(500) / 1000;
                    if secs > 0 && secs <= MAX_DURATION_SECONDS as u64 {
                        out.duration = Some(secs as i32);
                    }
                }
            }
            b"APIC" | b"PIC" if !front_cover => {
                if let Some((pic_type, img)) = parse_apic_frame(major == 2, data)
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
    if out.cover_art.is_none() {
        out.cover_art = fallback_cover;
    }
}

fn skip_terminated_text(data: &[u8], encoding: u8) -> Option<usize> {
    if matches!(encoding, 1 | 2) {
        let mut i = 0;
        while i + 1 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 {
                return Some(i + 2);
            }
            i += 2;
        }
        None
    } else {
        data.iter().position(|&b| b == 0).map(|i| i + 1)
    }
}

fn parse_apic_frame(is_v22: bool, data: &[u8]) -> Option<(u8, &[u8])> {
    let &encoding = data.first()?;
    let mut i = 1usize;
    if is_v22 {
        i = i.checked_add(3)?; // 3-byte image format
    } else {
        let mime_end = data.get(i..)?.iter().position(|&b| b == 0)?;
        i = i.checked_add(mime_end + 1)?;
    }
    let pic_type = *data.get(i)?;
    i = i.checked_add(1)?;
    let desc_len = skip_terminated_text(data.get(i..)?, encoding)?;
    i = i.checked_add(desc_len)?;
    let img = data.get(i..)?;
    (!img.is_empty()).then_some((pic_type, img))
}

fn parse_flac<R: Read + Seek + ?Sized>(reader: &mut R, file_size: u64, out: &mut AudioMetadata) {
    let mut pos = 4u64;
    let mut front_cover = false;
    let mut fallback_cover: Option<Vec<u8>> = None;
    loop {
        if pos + 4 > file_size || reader.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut hdr = [0u8; 4];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = hdr[0] & 0x80 != 0;
        let block_type = hdr[0] & 0x7F;
        let len = (usize::from(hdr[1]) << 16) | (usize::from(hdr[2]) << 8) | usize::from(hdr[3]);
        pos = pos.saturating_add(4);
        let next = pos.saturating_add(len as u64);
        if next > file_size {
            break;
        }
        if matches!(block_type, 0 | 4 | 6) && len <= MAX_TAG_BYTES {
            let mut block = vec![0u8; len];
            if reader.read_exact(&mut block).is_ok() {
                match block_type {
                    0 => parse_flac_streaminfo(&block, out),
                    4 => parse_flac_vorbis_comment(&block, out),
                    6 if !front_cover => {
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

fn parse_flac_vorbis_comment(block: &[u8], out: &mut AudioMetadata) {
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

fn parse_flac_picture(block: &[u8]) -> Option<(u32, &[u8])> {
    let mut pos = 0usize;
    let pic_type = read_be_u32(block, &mut pos)?;
    let mime_len = read_be_u32(block, &mut pos)? as usize;
    pos = pos.checked_add(mime_len)?;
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

struct MpegHeader {
    version: u8, // 1, 2, or 3 (2.5)
    bitrate_bps: u32,
    sample_rate: u32,
    samples_per_frame: u32,
    channel_mode: u8,
}

fn parse_mpeg_header(b: [u8; 4]) -> Option<MpegHeader> {
    if b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = match (b[1] >> 3) & 0x03 {
        3 => 1,
        2 => 2,
        0 => 3,
        _ => return None,
    };
    let layer = match (b[1] >> 1) & 0x03 {
        3 => 1,
        2 => 2,
        1 => 3,
        _ => return None,
    };
    let br_idx = ((b[2] >> 4) & 0x0F) as usize;
    let sr_idx = ((b[2] >> 2) & 0x03) as usize;
    if br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    const BR_V1_L1: [u16; 16] = [
        0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0,
    ];
    const BR_V1_L2: [u16; 16] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
    ];
    const BR_V1_L3: [u16; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const BR_V2_L1: [u16; 16] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0,
    ];
    const BR_V2_L23: [u16; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    let kbps = match (version, layer) {
        (1, 1) => BR_V1_L1[br_idx],
        (1, 2) => BR_V1_L2[br_idx],
        (1, 3) => BR_V1_L3[br_idx],
        (_, 1) => BR_V2_L1[br_idx],
        _ => BR_V2_L23[br_idx],
    };
    const SR: [[u32; 3]; 3] = [
        [44100, 48000, 32000],
        [22050, 24000, 16000],
        [11025, 12000, 8000],
    ];
    let sample_rate = SR[(version - 1) as usize][sr_idx];
    let samples_per_frame = match (version, layer) {
        (_, 1) => 384,
        (1, _) => 1152,
        (_, 2) => 1152,
        _ => 576,
    };
    Some(MpegHeader {
        version,
        bitrate_bps: u32::from(kbps) * 1000,
        sample_rate,
        samples_per_frame,
        channel_mode: (b[3] >> 6) & 0x03,
    })
}

fn sniff_mp3_duration<R: Read + Seek + ?Sized>(
    reader: &mut R,
    audio_start: u64,
    file_size: u64,
) -> Option<i32> {
    if reader.seek(SeekFrom::Start(audio_start)).is_err() {
        return None;
    }
    let to_read = (file_size - audio_start).min(MP3_SCAN_LIMIT as u64) as usize;
    if to_read < 4 {
        return None;
    }
    let mut buf = vec![0u8; to_read];
    let read = read_up_to(reader, &mut buf);
    let buf = &buf[..read];
    let mut i = 0usize;
    while i + 4 <= buf.len() {
        if let Some(hdr) = parse_mpeg_header([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) {
            if let Some(frames) = find_vbr_frames(&buf[i..], &hdr) {
                let total_samples = u64::from(frames) * u64::from(hdr.samples_per_frame);
                let sr = u64::from(hdr.sample_rate);
                let secs = total_samples.saturating_add(sr / 2) / sr;
                if secs > 0 && secs <= MAX_DURATION_SECONDS as u64 {
                    return Some(secs as i32);
                }
            }
            let frame_start = audio_start.saturating_add(i as u64);
            let id3v1_tail = if file_size >= frame_start + 128
                && reader.seek(SeekFrom::Start(file_size - 128)).is_ok()
            {
                let mut tag = [0u8; 3];
                if reader.read_exact(&mut tag).is_ok() && &tag == b"TAG" {
                    128u64
                } else {
                    0u64
                }
            } else {
                0u64
            };
            let audio_bytes = file_size.saturating_sub(frame_start + id3v1_tail);
            if hdr.bitrate_bps > 0 && audio_bytes > 0 {
                let bits = audio_bytes.saturating_mul(8);
                let br = u64::from(hdr.bitrate_bps);
                let secs = bits.saturating_add(br / 2) / br;
                if secs > 0 && secs <= MAX_DURATION_SECONDS as u64 {
                    return Some(secs as i32);
                }
            }
        }
        i += 1;
    }
    None
}

fn find_vbr_frames(frame: &[u8], hdr: &MpegHeader) -> Option<u32> {
    let side_info = if hdr.version == 1 {
        if hdr.channel_mode == 3 { 17 } else { 32 }
    } else if hdr.channel_mode == 3 {
        9
    } else {
        17
    };
    let xing = 4 + side_info;
    if frame.len() >= xing + 12
        && (frame[xing..xing + 4] == *b"Xing" || frame[xing..xing + 4] == *b"Info")
    {
        let flags = u32::from_be_bytes([
            frame[xing + 4],
            frame[xing + 5],
            frame[xing + 6],
            frame[xing + 7],
        ]);
        if flags & 0x01 != 0 {
            let frames = u32::from_be_bytes([
                frame[xing + 8],
                frame[xing + 9],
                frame[xing + 10],
                frame[xing + 11],
            ]);
            if frames > 0 {
                return Some(frames);
            }
        }
    }
    let vbri = 4 + 32;
    if frame.len() >= vbri + 18 && &frame[vbri..vbri + 4] == b"VBRI" {
        let frames = u32::from_be_bytes([
            frame[vbri + 14],
            frame[vbri + 15],
            frame[vbri + 16],
            frame[vbri + 17],
        ]);
        if frames > 0 {
            return Some(frames);
        }
    }
    None
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
