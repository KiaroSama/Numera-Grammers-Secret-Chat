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
    let (duration, waveform, _, _) = scan_voice_prefix(bytes)?;
    Some((duration, waveform))
}

fn scan_voice_prefix(bytes: &[u8]) -> Option<(i32, Vec<u8>, [u8; 4], u64)> {
    let data = &bytes[..bytes.len().min(MAX_VOICE_SNIFF_BYTES)];
    let mut position = 0usize;
    let mut serial: Option<[u8; 4]> = None;
    let mut pre_skip: Option<u16> = None;
    let mut last_granule: u64 = 0;
    let mut packet_index = 0usize;
    let mut current_len = 0usize;
    let mut packet_sizes = Vec::new();
    while position < data.len() {
        let Some(header_end) = position.checked_add(27) else {
            break;
        };
        let Some(header) = data.get(position..header_end) else {
            break;
        };
        if &header[..4] != b"OggS" || header[4] != 0 {
            break;
        }
        let flags = header[5];
        let count = usize::from(header[26]);
        let Some(lacing_end) = header_end.checked_add(count) else {
            break;
        };
        let Some(lacing) = data.get(header_end..lacing_end) else {
            break;
        };
        let body_len = lacing.iter().map(|n| usize::from(*n)).sum::<usize>();
        let Some(body_end) = lacing_end.checked_add(body_len) else {
            break;
        };
        let Some(body) = data.get(lacing_end..body_end) else {
            break;
        };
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
    let serial = serial?;
    let samples = last_granule.saturating_sub(skip);
    if samples == 0 {
        return None;
    }
    let duration = i32::try_from(samples.saturating_add(24_000) / 48_000)
        .unwrap_or(i32::MAX)
        .max(1);
    let waveform = pack_waveform(&packet_sizes);
    Some((duration, waveform, serial, skip))
}

const TAIL_GRANULE_SCAN_BYTES: u64 = 65_536;

fn scan_tail_granule(tail: &[u8], expected_serial: [u8; 4]) -> Option<u64> {
    let mut best: Option<u64> = None;
    let mut pos = 0usize;
    while let Some(rel) = tail[pos..].windows(4).position(|w| w == b"OggS") {
        let page = pos + rel;
        if let Some(header) = tail.get(page..page.saturating_add(27))
            && header.len() == 27
            && header[4] == 0
            && header[14..18] == expected_serial
        {
            let count = usize::from(header[26]);
            let end = page.checked_add(27).and_then(|n| n.checked_add(count));
            if let Some(lacing_end) = end
                && let Some(lacing) = tail.get(page + 27..lacing_end)
            {
                let body_len = lacing.iter().map(|n| usize::from(*n)).sum::<usize>();
                if lacing_end.saturating_add(body_len) <= tail.len() {
                    let granule = u64::from_le_bytes(header[6..14].try_into().ok()?);
                    if granule != u64::MAX && granule > best.unwrap_or(0) {
                        best = Some(granule);
                    }
                }
            }
        }
        pos = page + 1;
    }
    best
}

/// Bounded streaming wrapper over `sniff_voice_metadata` that reads 64 KiB
/// chunks incrementally, stops once `MAX_WAVEFORM_PACKETS` packets are collected,
/// and always rewinds `reader` back to its starting position before returning.
/// For streams larger than `8 MiB`, it also inspects the trailing `64 KiB` to
/// find the final granule.
pub fn sniff_voice_metadata_reader(
    reader: &mut (impl std::io::Read + std::io::Seek + ?Sized),
    size: u64,
) -> Option<(i32, Vec<u8>)> {
    use std::io::{Read, SeekFrom};
    const STREAM_CHUNK_BYTES: usize = 64 * 1024;
    let start = reader.stream_position().ok()?;
    let limit = usize::try_from(size)
        .unwrap_or(MAX_VOICE_SNIFF_BYTES)
        .min(MAX_VOICE_SNIFF_BYTES);
    let mut read_total = 0usize;
    let mut buf = zeroize::Zeroizing::new(Vec::<u8>::new());
    let mut chunk = zeroize::Zeroizing::new(vec![0u8; STREAM_CHUNK_BYTES]);
    let mut position = 0usize;
    let mut serial: Option<[u8; 4]> = None;
    let mut pre_skip: Option<u16> = None;
    let mut last_granule: u64 = 0;
    let mut packet_index = 0usize;
    let mut current_len = 0usize;
    let mut packet_sizes = Vec::new();
    let mut finished_packets = false;
    let mut stream_invalid = false;
    let mut eof = false;

    'outer: while !finished_packets && !stream_invalid {
        while position < buf.len() {
            let Some(header_end) = position.checked_add(27) else {
                break 'outer;
            };
            if buf.len() < header_end {
                break;
            }
            let header = &buf[position..header_end];
            if &header[..4] != b"OggS" || header[4] != 0 {
                break 'outer;
            }
            let flags = header[5];
            let count = usize::from(header[26]);
            let Some(lacing_end) = header_end.checked_add(count) else {
                break 'outer;
            };
            if buf.len() < lacing_end {
                break;
            }
            let body_len = buf[header_end..lacing_end]
                .iter()
                .map(|n| usize::from(*n))
                .sum::<usize>();
            let Some(body_end) = lacing_end.checked_add(body_len) else {
                break 'outer;
            };
            if buf.len() < body_end {
                break;
            }
            let Ok(page_serial): std::result::Result<[u8; 4], _> = header[14..18].try_into() else {
                stream_invalid = true;
                break 'outer;
            };
            let granule_bytes: [u8; 8] = match header[6..14].try_into() {
                Ok(b) => b,
                Err(_) => {
                    stream_invalid = true;
                    break 'outer;
                }
            };
            let mut skip_page = false;
            match serial {
                None => {
                    if flags & 2 == 0 {
                        stream_invalid = true;
                        break 'outer;
                    }
                    serial = Some(page_serial);
                }
                Some(expected) if expected != page_serial => skip_page = true,
                Some(_) => {}
            }
            if !skip_page {
                let granule = u64::from_le_bytes(granule_bytes);
                if granule != u64::MAX && granule > last_granule {
                    last_granule = granule;
                }
                let mut offset = 0usize;
                for i in 0..count {
                    let seg = buf[header_end + i];
                    let seg_len = usize::from(seg);
                    let Some(seg_end) = offset.checked_add(seg_len) else {
                        stream_invalid = true;
                        break 'outer;
                    };
                    let seg_abs_start = lacing_end + offset;
                    let seg_abs_end = lacing_end + seg_end;
                    if seg_abs_end > body_end {
                        stream_invalid = true;
                        break 'outer;
                    }
                    let seg_bytes = &buf[seg_abs_start..seg_abs_end];
                    offset = seg_end;
                    if packet_index == 0
                        && pre_skip.is_none()
                        && current_len == 0
                        && seg_bytes.len() >= 12
                    {
                        if !seg_bytes.starts_with(b"OpusHead") {
                            stream_invalid = true;
                            break 'outer;
                        }
                        pre_skip = Some(u16::from_le_bytes([seg_bytes[10], seg_bytes[11]]));
                    }
                    current_len = current_len.saturating_add(seg_len);
                    if seg < 255 {
                        if packet_index == 0 && pre_skip.is_none() {
                            stream_invalid = true;
                            break 'outer;
                        }
                        if packet_index >= 2 && packet_sizes.len() < MAX_WAVEFORM_PACKETS {
                            packet_sizes.push(current_len);
                        }
                        packet_index += 1;
                        current_len = 0;
                    }
                }
                if packet_sizes.len() >= MAX_WAVEFORM_PACKETS {
                    finished_packets = true;
                }
            }
            position = body_end;
            if finished_packets {
                break 'outer;
            }
        }
        if position > 0 {
            buf.drain(..position);
            position = 0;
        }
        if eof || read_total >= limit {
            break;
        }
        let want = (limit - read_total).min(STREAM_CHUNK_BYTES);
        match reader.read(&mut chunk[..want]) {
            Ok(0) => eof = true,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                read_total += n;
            }
            Err(_) => break,
        }
    }

    let mut result = if !stream_invalid
        && let Some(skip_u16) = pre_skip
        && let Some(serial_bytes) = serial
    {
        let skip = u64::from(skip_u16);
        let samples = last_granule.saturating_sub(skip);
        if samples > 0 {
            let duration = i32::try_from(samples.saturating_add(24_000) / 48_000)
                .unwrap_or(i32::MAX)
                .max(1);
            Some((duration, pack_waveform(&packet_sizes), serial_bytes, skip))
        } else {
            None
        }
    } else {
        None
    };

    if (finished_packets || size > MAX_VOICE_SNIFF_BYTES as u64)
        && let Some((ref mut duration, _, serial_bytes, skip)) = result
    {
        let tail_len = size.min(TAIL_GRANULE_SCAN_BYTES);
        let tail_offset = start.saturating_add(size.saturating_sub(tail_len));
        if reader.seek(SeekFrom::Start(tail_offset)).is_ok() {
            let mut tail = zeroize::Zeroizing::new(Vec::with_capacity(tail_len as usize));
            if Read::take(&mut *reader, tail_len)
                .read_to_end(&mut tail)
                .is_ok()
                && let Some(tail_granule) = scan_tail_granule(&tail, serial_bytes)
            {
                let samples = tail_granule.saturating_sub(skip);
                if samples > 0 {
                    *duration = i32::try_from(samples.saturating_add(24_000) / 48_000)
                        .unwrap_or(i32::MAX)
                        .max(1);
                }
            }
        }
    }
    let _ = reader.seek(SeekFrom::Start(start));
    result.map(|(duration, waveform, _, _)| (duration, waveform))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom};

    fn ogg_page(serial: [u8; 4], flags: u8, granule: u64, payload: &[u8]) -> Vec<u8> {
        let mut page = Vec::with_capacity(28 + payload.len());
        page.extend_from_slice(b"OggS");
        page.push(0);
        page.push(flags);
        page.extend_from_slice(&granule.to_le_bytes());
        page.extend_from_slice(&serial);
        page.extend_from_slice(&0u32.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes());
        page.push(1);
        page.push(payload.len() as u8);
        page.extend_from_slice(payload);
        page
    }

    struct SparseOggStream {
        size: u64,
        pos: u64,
        head: Vec<u8>,
        tail_start: u64,
        tail: Vec<u8>,
    }

    impl Read for SparseOggStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.size {
                return Ok(0);
            }
            let avail = (self.size - self.pos).min(buf.len() as u64) as usize;
            for (i, byte) in buf[..avail].iter_mut().enumerate() {
                let offset = self.pos + i as u64;
                *byte = if offset < self.head.len() as u64 {
                    self.head[offset as usize]
                } else if offset >= self.tail_start
                    && offset - self.tail_start < self.tail.len() as u64
                {
                    self.tail[(offset - self.tail_start) as usize]
                } else {
                    0
                };
            }
            self.pos += avail as u64;
            Ok(avail)
        }
    }

    impl Seek for SparseOggStream {
        fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
            let next = match style {
                SeekFrom::Start(n) => n as i128,
                SeekFrom::Current(d) => self.pos as i128 + d as i128,
                SeekFrom::End(d) => self.size as i128 + d as i128,
            };
            if next < 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
            }
            self.pos = next as u64;
            Ok(self.pos)
        }
    }

    #[test]
    fn sniffs_tail_granule_for_oversized_ogg_opus_voice_note() {
        let serial = [0x11, 0x22, 0x33, 0x44];
        let mut opus_head = b"OpusHead\x01\x01".to_vec();
        opus_head.extend_from_slice(&312u16.to_le_bytes());
        opus_head.extend_from_slice(&48_000u32.to_le_bytes());
        opus_head.extend_from_slice(&0u16.to_le_bytes());
        opus_head.push(0);
        let mut opus_tags = b"OpusTags".to_vec();
        opus_tags.extend_from_slice(&0u32.to_le_bytes());
        opus_tags.extend_from_slice(&0u32.to_le_bytes());

        let mut head = ogg_page(serial, 0x02, 0, &opus_head);
        head.extend_from_slice(&ogg_page(serial, 0x00, 0, &opus_tags));
        // Leading audio page only represents 2 seconds.
        head.extend_from_slice(&ogg_page(serial, 0x00, 48_000 * 2 + 312, &[0x55; 24]));

        // Final audio page past 8 MiB represents 420 seconds (7 minutes).
        let total_size = 9 * 1024 * 1024u64;
        let tail = ogg_page(serial, 0x04, 48_000 * 420 + 312, &[0x66; 24]);
        let mut stream = SparseOggStream {
            size: total_size,
            pos: 0,
            head,
            tail_start: total_size - 256,
            tail,
        };
        let (duration, waveform) =
            sniff_voice_metadata_reader(&mut stream, total_size).expect("tail duration");
        assert_eq!(duration, 420);
        assert_eq!(waveform.len(), WAVEFORM_BYTES);
        assert_eq!(stream.pos, 0);
    }
}
