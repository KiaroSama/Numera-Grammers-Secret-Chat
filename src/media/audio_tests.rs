use super::*;

fn id3v2_header(major: u8, payload_len: usize) -> Vec<u8> {
    let s = payload_len as u32;
    vec![
        b'I',
        b'D',
        b'3',
        major,
        0,
        0,
        ((s >> 21) & 0x7F) as u8,
        ((s >> 14) & 0x7F) as u8,
        ((s >> 7) & 0x7F) as u8,
        (s & 0x7F) as u8,
    ]
}

fn id3v23_frame(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(payload);
    out
}

fn id3v24_frame(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let s = payload.len() as u32;
    let mut out = Vec::with_capacity(10 + payload.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&[
        ((s >> 21) & 0x7F) as u8,
        ((s >> 14) & 0x7F) as u8,
        ((s >> 7) & 0x7F) as u8,
        (s & 0x7F) as u8,
        0,
        0,
    ]);
    out.extend_from_slice(payload);
    out
}

fn utf16_le_payload(text: &str) -> Vec<u8> {
    let mut out = vec![1, 0xFF, 0xFE];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

#[test]
fn sniffs_id3v23_utf16_and_apic_cover_with_cbr_mp3_duration() {
    let mut frames = Vec::new();
    frames.extend(id3v23_frame(b"TIT2", &utf16_le_payload("Be To Madyoonam")));
    frames.extend(id3v23_frame(b"TPE1", &utf16_le_payload("Moein")));
    let cover = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    let mut apic = vec![0u8]; // Latin-1
    apic.extend_from_slice(b"image/png\0");
    apic.push(3); // Front cover
    apic.push(0); // Empty desc
    apic.extend_from_slice(&cover);
    frames.extend(id3v23_frame(b"APIC", &apic));

    let mut mp3 = id3v2_header(3, frames.len());
    mp3.extend(frames);
    // MPEG1 Layer III, 128 kbps (idx 9), 44100 Hz (idx 0), stereo.
    mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    mp3.resize(mp3.len() + 128_000 / 8 * 5 - 4, 0); // 5 seconds at 128 kbps

    let info = sniff_audio_metadata(&mp3).expect("audio metadata");
    assert_eq!(info.title.as_deref(), Some("Be To Madyoonam"));
    assert_eq!(info.performer.as_deref(), Some("Moein"));
    assert_eq!(info.duration, Some(5));
    assert_eq!(info.cover_art.as_deref(), Some(cover.as_slice()));
}

#[test]
fn sniffs_id3v24_utf8_xing_vbr_duration_and_preserves_caller_fields() {
    let mut frames = Vec::new();
    let mut title = vec![3u8];
    title.extend_from_slice("آهنگ تست".as_bytes());
    frames.extend(id3v24_frame(b"TIT2", &title));
    let mut artist = vec![3u8];
    artist.extend_from_slice(b"Artist Name");
    frames.extend(id3v24_frame(b"TPE1", &artist));

    let mut mp3 = id3v2_header(4, frames.len());
    mp3.extend(frames);
    mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]); // 1152 samples/frame @ 44100 Hz
    mp3.extend_from_slice(&[0u8; 32]); // stereo side info
    mp3.extend_from_slice(b"Xing");
    mp3.extend_from_slice(&1u32.to_be_bytes()); // frames flag
    mp3.extend_from_slice(&383u32.to_be_bytes()); // ~10.005s

    let mut metadata = Metadata {
        title: Some("Caller Title".into()),
        ..Default::default()
    };
    let len = mp3.len() as u64;
    apply_audio_metadata(MediaKind::Audio, &mut metadata, &mut Cursor::new(&mp3), len);
    assert_eq!(metadata.title.as_deref(), Some("Caller Title"));
    assert_eq!(metadata.performer.as_deref(), Some("Artist Name"));
    assert_eq!(metadata.duration, Some(10));
}

#[test]
fn sniffs_flac_streaminfo_vorbis_comment_and_picture() {
    let mut flac = b"fLaC".to_vec();
    // STREAMINFO (34 bytes, 44100 Hz, 44100 * 7 samples -> 7s)
    let mut streaminfo = vec![0u8; 34];
    let sr = 44_100u32;
    streaminfo[10] = (sr >> 12) as u8;
    streaminfo[11] = (sr >> 4) as u8;
    streaminfo[12] = (sr << 4) as u8;
    let samples = 44_100u64 * 7;
    streaminfo[13] = ((samples >> 32) & 0x0F) as u8;
    streaminfo[14] = (samples >> 24) as u8;
    streaminfo[15] = (samples >> 16) as u8;
    streaminfo[16] = (samples >> 8) as u8;
    streaminfo[17] = samples as u8;
    flac.extend_from_slice(&[0, 0, 0, 34]);
    flac.extend(streaminfo);

    // VORBIS_COMMENT
    let mut vc = Vec::new();
    vc.extend_from_slice(&0u32.to_le_bytes()); // vendor len
    vc.extend_from_slice(&2u32.to_le_bytes()); // 2 comments
    for c in ["TITLE=Track One", "ARTIST=Composer"] {
        vc.extend_from_slice(&(c.len() as u32).to_le_bytes());
        vc.extend_from_slice(c.as_bytes());
    }
    flac.extend_from_slice(&[4, 0, 0, vc.len() as u8]);
    flac.extend(vc);

    // PICTURE (last block)
    let img = [1u8, 2, 3, 4, 5];
    let mut pic = Vec::new();
    pic.extend_from_slice(&3u32.to_be_bytes()); // front cover
    pic.extend_from_slice(&10u32.to_be_bytes());
    pic.extend_from_slice(b"image/jpeg");
    pic.extend_from_slice(&0u32.to_be_bytes()); // desc len
    pic.extend_from_slice(&[0u8; 16]); // w,h,depth,colors
    pic.extend_from_slice(&(img.len() as u32).to_be_bytes());
    pic.extend_from_slice(&img);
    flac.extend_from_slice(&[0x86, 0, 0, pic.len() as u8]);
    flac.extend(pic);

    let info = sniff_audio_metadata(&flac).expect("flac metadata");
    assert_eq!(info.duration, Some(7));
    assert_eq!(info.title.as_deref(), Some("Track One"));
    assert_eq!(info.performer.as_deref(), Some("Composer"));
    assert_eq!(info.cover_art.as_deref(), Some(img.as_slice()));
}
