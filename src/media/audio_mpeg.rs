use super::{MAX_DURATION_SECONDS, MP3_SCAN_LIMIT, read_up_to};
use std::io::{Read, Seek, SeekFrom};
use zeroize::Zeroizing;

struct MpegHeader {
    version: u8, // 1, 2, or 3 (2.5)
    layer: u8,
    bitrate_bps: u32,
    sample_rate: u32,
    samples_per_frame: u32,
    channel_mode: u8,
    padding: u32,
    has_crc: bool,
}

impl MpegHeader {
    fn frame_len(&self) -> usize {
        if self.layer == 1 {
            ((12 * self.bitrate_bps / self.sample_rate) + self.padding) as usize * 4
        } else {
            let coef = if self.version == 1 || self.layer == 2 {
                144
            } else {
                72
            };
            ((coef * self.bitrate_bps / self.sample_rate) + self.padding) as usize
        }
    }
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
        layer,
        bitrate_bps: u32::from(kbps) * 1000,
        sample_rate,
        samples_per_frame,
        channel_mode: (b[3] >> 6) & 0x03,
        padding: u32::from((b[2] >> 1) & 0x01),
        has_crc: (b[1] & 0x01) == 0,
    })
}

pub(super) fn sniff_mp3_duration<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    audio_start: u64,
    file_size: u64,
) -> Option<i32> {
    let abs_audio = start.checked_add(audio_start)?;
    if reader.seek(SeekFrom::Start(abs_audio)).is_err() {
        return None;
    }
    let to_read = (file_size - audio_start).min(MP3_SCAN_LIMIT as u64) as usize;
    if to_read < 4 {
        return None;
    }
    let mut buf = Zeroizing::new(vec![0u8; to_read]);
    let read = read_up_to(reader, &mut buf);
    let buf = &buf[..read];
    // Probe optional ID3v1 tail once outside the byte-by-byte MPEG sync loop.
    let id3v1_tail = if file_size >= 128
        && let Some(tail_pos) = start.checked_add(file_size - 128)
        && reader.seek(SeekFrom::Start(tail_pos)).is_ok()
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
    let mut i = 0usize;
    let mut id3_first_frame: Option<(u64, u32)> = None;
    while i + 4 <= buf.len() {
        if let Some(hdr) = parse_mpeg_header([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) {
            if let Some(frames) = find_vbr_frames(&buf[i..], &hdr) {
                let total_samples = u64::from(frames) * u64::from(hdr.samples_per_frame);
                let sr = u64::from(hdr.sample_rate);
                let secs = total_samples.saturating_add(sr / 2) / sr;
                if secs <= MAX_DURATION_SECONDS as u64 {
                    return Some(secs.max(1) as i32);
                }
                return None;
            }
            let frame_len = hdr.frame_len();
            let confirmed_sync = if let Some(next_off) = i.checked_add(frame_len)
                && let Some(next_hdr_bytes) = buf.get(next_off..next_off + 4)
            {
                parse_mpeg_header([
                    next_hdr_bytes[0],
                    next_hdr_bytes[1],
                    next_hdr_bytes[2],
                    next_hdr_bytes[3],
                ])
                .is_some_and(|n| {
                    n.version == hdr.version
                        && n.layer == hdr.layer
                        && n.sample_rate == hdr.sample_rate
                })
            } else {
                // Allow genuine short clips shorter than two MPEG frames.
                i.saturating_add(frame_len).saturating_add(4) > buf.len()
            };
            if confirmed_sync {
                let frame_start = audio_start.saturating_add(i as u64);
                let audio_bytes = file_size.saturating_sub(frame_start + id3v1_tail);
                if hdr.bitrate_bps > 0 && audio_bytes > 0 {
                    let bits = audio_bytes.saturating_mul(8);
                    let br = u64::from(hdr.bitrate_bps);
                    let secs = bits.saturating_add(br / 2) / br;
                    if secs <= MAX_DURATION_SECONDS as u64 {
                        return Some(secs.max(1) as i32);
                    }
                }
                return None;
            }
            if i == 0 && audio_start > 0 && id3_first_frame.is_none() {
                id3_first_frame = Some((audio_start, hdr.bitrate_bps));
            }
        }
        i += 1;
    }
    if let Some((frame_start, bitrate_bps)) = id3_first_frame {
        let audio_bytes = file_size.saturating_sub(frame_start + id3v1_tail);
        if bitrate_bps > 0 && audio_bytes > 0 {
            let bits = audio_bytes.saturating_mul(8);
            let br = u64::from(bitrate_bps);
            let secs = bits.saturating_add(br / 2) / br;
            if secs <= MAX_DURATION_SECONDS as u64 {
                return Some(secs.max(1) as i32);
            }
        }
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
    let crc = if hdr.has_crc { 2 } else { 0 };
    let xing = 4 + crc + side_info;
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
