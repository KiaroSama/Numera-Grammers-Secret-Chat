//! Pure-Rust bounded header sniffing for image dimensions (`PNG`, `JPEG`, `WebP`).

const MAX_DIMENSION: i32 = 32_768;

fn valid_pair(w: u32, h: u32) -> Option<(i32, i32)> {
    let w = i32::try_from(w).ok()?;
    let h = i32::try_from(h).ok()?;
    if (1..=MAX_DIMENSION).contains(&w) && (1..=MAX_DIMENSION).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

/// Inspect up to the leading header bytes of an image without decoding pixels.
pub fn sniff_image_dimensions(bytes: &[u8]) -> Option<(i32, i32)> {
    sniff_png(bytes)
        .or_else(|| sniff_jpeg(bytes))
        .or_else(|| sniff_webp(bytes))
}

fn sniff_png(bytes: &[u8]) -> Option<(i32, i32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    valid_pair(w, h)
}

fn sniff_jpeg(bytes: &[u8]) -> Option<(i32, i32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2;
    while index + 1 < bytes.len() {
        if bytes[index] != 0xFF {
            return None;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let marker = bytes[index];
        index += 1;
        // Standalone markers carry no segment length.
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if index + 2 > bytes.len() {
            return None;
        }
        let segment_len = usize::from(u16::from_be_bytes([bytes[index], bytes[index + 1]]));
        if segment_len < 2 || index + segment_len > bytes.len() {
            return None;
        }
        if matches!(marker, 0xC0..=0xC3) {
            if segment_len < 7 {
                return None;
            }
            let h = u32::from(u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]));
            return valid_pair(w, h);
        }
        index += segment_len;
    }
    None
}

fn sniff_webp(bytes: &[u8]) -> Option<(i32, i32)> {
    if bytes.len() < 30 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" => {
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            valid_pair(w, h)
        }
        b"VP8 " => {
            if bytes[23..26] != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            valid_pair(w, h)
        }
        b"VP8L" => {
            if bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            valid_pair(w, h)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_webp_vp8_vp8l_and_rejects_bad_signatures() {
        let mut vp8 = vec![0u8; 30];
        vp8[0..4].copy_from_slice(b"RIFF");
        vp8[8..12].copy_from_slice(b"WEBP");
        vp8[12..16].copy_from_slice(b"VP8 ");
        vp8[23..26].copy_from_slice(&[0x9D, 0x01, 0x2A]);
        vp8[26..28].copy_from_slice(&640u16.to_le_bytes());
        vp8[28..30].copy_from_slice(&480u16.to_le_bytes());
        assert_eq!(sniff_image_dimensions(&vp8), Some((640, 480)));
        vp8[23] = 0x00;
        assert_eq!(sniff_image_dimensions(&vp8), None);

        let mut vp8l = vec![0u8; 30];
        vp8l[0..4].copy_from_slice(b"RIFF");
        vp8l[8..12].copy_from_slice(b"WEBP");
        vp8l[12..16].copy_from_slice(b"VP8L");
        vp8l[20] = 0x2F;
        let bits = (319u32) | (239u32 << 14);
        vp8l[21..25].copy_from_slice(&bits.to_le_bytes());
        assert_eq!(sniff_image_dimensions(&vp8l), Some((320, 240)));
        vp8l[20] = 0x00;
        assert_eq!(sniff_image_dimensions(&vp8l), None);
    }

    #[test]
    fn sniffs_progressive_jpeg_past_restart_markers_and_caps_dimension() {
        // SOI + RST0 (standalone) + APP0 (len 4) + SOF2 (progressive, 100x200)
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xD0, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC2, 0x00, 0x0B,
            0x08, 0x00, 0xC8, 0x00, 0x64, 0x01, 0x01, 0x11, 0x00,
        ];
        assert_eq!(sniff_image_dimensions(&jpeg), Some((100, 200)));

        // SOF3 uses the same frame-header dimensions for lossless JPEG.
        let mut lossless = jpeg;
        lossless[11] = 0xC3;
        assert_eq!(sniff_image_dimensions(&lossless), Some((100, 200)));
        assert_eq!(sniff_image_dimensions(&lossless[..22]), None);
        lossless[17..19].copy_from_slice(&32_769u16.to_be_bytes());
        assert_eq!(sniff_image_dimensions(&lossless), None);
        lossless[17..19].copy_from_slice(&0u16.to_be_bytes());
        assert_eq!(sniff_image_dimensions(&lossless), None);

        // PNG with width > MAX_DIMENSION (32_769) is rejected.
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&32_769u32.to_be_bytes());
        png[20..24].copy_from_slice(&100u32.to_be_bytes());
        assert_eq!(sniff_image_dimensions(&png), None);
    }
}
