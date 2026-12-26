//! Bounded Ogg/Vorbis-comment classification shared with the consumer contract.
pub const HEADER_BYTES: usize = 64 * 1024;
const MUSIC_TAGS: [&[u8]; 8] = [
    b"TITLE",
    b"ARTIST",
    b"ALBUM",
    b"ALBUMARTIST",
    b"TRACKNUMBER",
    b"GENRE",
    b"PERFORMER",
    b"COMPOSER",
];
pub fn looks_like_voice(header: &[u8]) -> Option<bool> {
    let data = &header[..header.len().min(HEADER_BYTES)];
    let mut packets = Vec::new();
    let mut current = Vec::new();
    let mut serial = None;
    let mut position: usize = 0;
    while packets.len() < 2 {
        let page = data.get(position..position.checked_add(27)?)?;
        if &page[..4] != b"OggS" || page[4] != 0 {
            return None;
        }
        let flags = page[5];
        let count = usize::from(page[26]);
        let lacing = data.get(position + 27..position + 27 + count)?;
        let mut body = position + 27 + count;
        let end = body + lacing.iter().map(|n| usize::from(*n)).sum::<usize>();
        if end > data.len() {
            return None;
        }
        if serial.is_none() {
            if flags & 2 == 0 {
                return None;
            }
            serial = Some(page[14..18].to_vec());
        }
        if serial.as_deref() == Some(&page[14..18]) {
            if (flags & 1 != 0) != !current.is_empty() {
                return None;
            }
            for size in lacing {
                let size = usize::from(*size);
                current.extend_from_slice(&data[body..body + size]);
                body += size;
                if size < 255 {
                    packets.push(std::mem::take(&mut current));
                    if packets.len() == 2 {
                        break;
                    }
                }
            }
        }
        position = end;
    }
    let magic = if packets[0].starts_with(b"OpusHead") {
        b"OpusTags".as_slice()
    } else if packets[0].starts_with(b"\x01vorbis") {
        b"\x03vorbis".as_slice()
    } else {
        return None;
    };
    let block = packets[1].strip_prefix(magic)?;
    let mut cursor = 0;
    field(block, &mut cursor)?;
    let count = number(block, &mut cursor)? as usize;
    if count > (block.len() - cursor) / 4 {
        return None;
    }
    let mut music = false;
    for _ in 0..count {
        let tag = field(block, &mut cursor)?;
        if let Some(equal) = tag.iter().position(|b| *b == b'=') {
            music |= MUSIC_TAGS
                .iter()
                .any(|name| tag[..equal].eq_ignore_ascii_case(name));
        }
    }
    Some(!music)
}
fn number(bytes: &[u8], cursor: &mut usize) -> Option<u32> {
    let end = cursor.checked_add(4)?;
    let n = u32::from_le_bytes(bytes.get(*cursor..end)?.try_into().ok()?);
    *cursor = end;
    Some(n)
}
fn field<'a>(bytes: &'a [u8], cursor: &mut usize) -> Option<&'a [u8]> {
    let count = number(bytes, cursor)? as usize;
    let end = cursor.checked_add(count)?;
    let data = bytes.get(*cursor..end)?;
    *cursor = end;
    Some(data)
}

const MAX_VOICE_SNIFF_BYTES: usize = 8 * 1024 * 1024;
const MAX_WAVEFORM_PACKETS: usize = 4096;
const WAVEFORM_BINS: usize = 100;
const WAVEFORM_BYTES: usize = 63;

/// Extract Ogg Opus playback duration (seconds) and a 100-bin 5-bit packed
/// Telegram waveform (`63` bytes) from raw bytes. Returns `None` for non-Opus
/// streams or streams lacking a positive granule position after `pre_skip`.
pub fn sniff_voice_metadata(bytes: &[u8]) -> Option<(i32, Vec<u8>)> {
    let data = &bytes[..bytes.len().min(MAX_VOICE_SNIFF_BYTES)];
    let mut position = 0usize;
    let mut serial: Option<[u8; 4]> = None;
    let mut pre_skip: Option<u16> = None;
    let mut last_granule: u64 = 0;
    let mut packet_index = 0usize;
    let mut current_len = 0usize;
    let mut packet_sizes = Vec::new();
    while position < data.len() {
        let header = data.get(position..position.checked_add(27)?)?;
        if &header[..4] != b"OggS" || header[4] != 0 {
            break;
        }
        let flags = header[5];
        let count = usize::from(header[26]);
        let lacing_end = position.checked_add(27)?.checked_add(count)?;
        let lacing = data.get(position + 27..lacing_end)?;
        let body_len = lacing.iter().map(|n| usize::from(*n)).sum::<usize>();
        let body_end = lacing_end.checked_add(body_len)?;
        let body = data.get(lacing_end..body_end)?;
        let page_serial: [u8; 4] = header[14..18].try_into().ok()?;
        match serial {
            None => {
                if flags & 2 == 0 {
                    return None;
                }
                serial = Some(page_serial);
            }
            Some(expected) if expected != page_serial => {
                position = body_end;
                continue;
            }
            Some(_) => {}
        }
        let granule = u64::from_le_bytes(header[6..14].try_into().ok()?);
        if granule != u64::MAX && granule > last_granule {
            last_granule = granule;
        }
        let mut offset = 0usize;
        for &seg in lacing {
            let seg_len = usize::from(seg);
            let chunk = body.get(offset..offset.checked_add(seg_len)?)?;
            offset += seg_len;
            if packet_index == 0 && pre_skip.is_none() && current_len == 0 && chunk.len() >= 12 {
                if !chunk.starts_with(b"OpusHead") {
                    return None;
                }
                pre_skip = Some(u16::from_le_bytes([chunk[10], chunk[11]]));
            }
            current_len = current_len.saturating_add(seg_len);
            if seg < 255 {
                if packet_index == 0 && pre_skip.is_none() {
                    return None;
                }
                if packet_index >= 2 && packet_sizes.len() < MAX_WAVEFORM_PACKETS {
                    packet_sizes.push(current_len);
                }
                packet_index += 1;
                current_len = 0;
            }
        }
        position = body_end;
    }
    let skip = u64::from(pre_skip?);
    let samples = last_granule.saturating_sub(skip);
    if samples == 0 {
        return None;
    }
    let duration = i32::try_from(samples.saturating_add(24_000) / 48_000)
        .unwrap_or(i32::MAX)
        .max(1);
    let waveform = pack_waveform(&packet_sizes);
    Some((duration, waveform))
}

/// Bounded streaming wrapper over `sniff_voice_metadata` that always rewinds
/// `reader` back to its starting position before returning.
pub fn sniff_voice_metadata_reader(
    reader: &mut (impl std::io::Read + std::io::Seek + ?Sized),
    size: u64,
) -> Option<(i32, Vec<u8>)> {
    use std::io::Read;
    let start = reader.stream_position().ok()?;
    let to_read = usize::try_from(size)
        .unwrap_or(MAX_VOICE_SNIFF_BYTES)
        .min(MAX_VOICE_SNIFF_BYTES);
    let mut buffer = Vec::with_capacity(to_read.min(64 * 1024));
    let _ = Read::take(&mut *reader, to_read as u64).read_to_end(&mut buffer);
    let _ = reader.seek(std::io::SeekFrom::Start(start));
    sniff_voice_metadata(&buffer)
}

fn pack_waveform(packet_sizes: &[usize]) -> Vec<u8> {
    let mut bins = [0usize; WAVEFORM_BINS];
    if !packet_sizes.is_empty() {
        let len = packet_sizes.len();
        for (i, bin) in bins.iter_mut().enumerate() {
            let start = i * len / WAVEFORM_BINS;
            let end = ((i + 1) * len / WAVEFORM_BINS).max(start + 1).min(len);
            let peak = packet_sizes[start..end].iter().copied().max().unwrap_or(0);
            *bin = peak;
        }
    }
    let max_val = bins.iter().copied().max().unwrap_or(0).max(1);
    let mut packed = vec![0u8; WAVEFORM_BYTES];
    for (i, &val) in bins.iter().enumerate() {
        let sample = ((val * 31) / max_val).min(31) as u8;
        let bit_pos = i * 5;
        let byte_idx = bit_pos / 8;
        let bit_off = bit_pos % 8;
        packed[byte_idx] |= sample << bit_off;
        if bit_off > 3 && byte_idx + 1 < WAVEFORM_BYTES {
            packed[byte_idx + 1] |= sample >> (8 - bit_off);
        }
    }
    packed
}
