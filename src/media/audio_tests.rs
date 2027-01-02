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

    // Keep the FLAC streaminfo's known positive duration useful even when
    // rounding to whole seconds would yield zero. A zero sample count or
    // sample rate is still unknown, and the duration cap still applies.
    for (sample_rate, total_samples, expected) in [
        (48_000u32, 1u64, Some(1)),
        (48_000, 2_400, Some(1)),
        (48_000, 6_000, Some(1)),
        (48_000, 23_952, Some(1)),
        (48_000, 24_000, Some(1)),
        (48_000, 72_000, Some(2)),
        (48_000, 0, None),
        (0, 48_000, None),
        (
            1_000,
            u64::from(MAX_DURATION_SECONDS as u32) * 1_000,
            Some(MAX_DURATION_SECONDS),
        ),
        (
            1_000,
            u64::from(MAX_DURATION_SECONDS as u32 + 1) * 1_000,
            None,
        ),
    ] {
        let mut candidate = flac.clone();
        let streaminfo = &mut candidate[8..42];
        streaminfo[10] = (sample_rate >> 12) as u8;
        streaminfo[11] = (sample_rate >> 4) as u8;
        streaminfo[12] = (sample_rate << 4) as u8;
        streaminfo[13] = ((total_samples >> 32) & 0x0F) as u8;
        streaminfo[14] = (total_samples >> 24) as u8;
        streaminfo[15] = (total_samples >> 16) as u8;
        streaminfo[16] = (total_samples >> 8) as u8;
        streaminfo[17] = total_samples as u8;
        let info = sniff_audio_metadata(&candidate).expect("FLAC tag metadata");
        assert_eq!(
            info.duration, expected,
            "duration at {sample_rate} Hz with {total_samples} samples"
        );
        assert_eq!(info.title.as_deref(), Some("Track One"));
        assert_eq!(info.performer.as_deref(), Some("Composer"));
        assert_eq!(info.cover_art.as_deref(), Some(img.as_slice()));
    }
}

#[test]
fn sniffs_id3v22_pic_tle_and_non_front_cover_fallback() {
    let mut frames = Vec::new();
    let push_v22 = |out: &mut Vec<u8>, id: &[u8; 3], data: &[u8]| {
        out.extend_from_slice(id);
        let l = data.len() as u32;
        out.extend_from_slice(&[(l >> 16) as u8, (l >> 8) as u8, l as u8]);
        out.extend_from_slice(data);
    };
    push_v22(&mut frames, b"TT2", b"\0Retro Title");
    push_v22(&mut frames, b"TP1", b"\0Retro Artist");
    push_v22(&mut frames, b"TLE", b"\x0012345");
    // Non-front cover (type 6) should still be used as fallback when no front cover exists.
    let img = [0xFFu8, 0xD8, 0xFF, 0xD9];
    let mut pic = vec![0u8];
    pic.extend_from_slice(b"JPG");
    pic.push(6);
    pic.push(0);
    pic.extend_from_slice(&img);
    push_v22(&mut frames, b"PIC", &pic);

    let mut tag = id3v2_header(2, frames.len());
    tag.extend(frames);
    let info = sniff_audio_metadata(&tag).expect("id3v2.2 metadata");
    assert_eq!(info.title.as_deref(), Some("Retro Title"));
    assert_eq!(info.performer.as_deref(), Some("Retro Artist"));
    assert_eq!(info.duration, Some(12));
    assert_eq!(info.cover_art.as_deref(), Some(img.as_slice()));
}

#[test]
fn sniffs_id3v23_ext_header_unsync_utf16be_and_tlen() {
    let mut raw_title = vec![2u8]; // UTF-16BE
    for u in "BE Title".encode_utf16() {
        raw_title.extend_from_slice(&u.to_be_bytes());
    }
    let mut frames = Vec::new();
    frames.extend(id3v23_frame(b"TIT2", &raw_title));
    frames.extend(id3v23_frame(b"TLEN", b"\09000"));
    // Invalid encoding byte is ignored without corrupting valid frames.
    frames.extend(id3v23_frame(b"TPE1", b"\x09Bad"));
    // APIC with UTF-16 description terminated by 0x00 0x00.
    let img = [1u8, 2, 3, 4];
    let mut apic = vec![1u8]; // UTF-16
    apic.extend_from_slice(b"image/jpeg\0");
    apic.push(3);
    apic.extend_from_slice(&[0xFF, 0xFE, b'c', 0, 0, 0]);
    apic.extend_from_slice(&img);
    frames.extend(id3v23_frame(b"APIC", &apic));

    // Prepend 6-byte ext header (size=6 + 2 flags + 4 padding=0 = 10 bytes total).
    let mut body = vec![0, 0, 0, 6, 0, 0, 0, 0, 0, 0];
    body.extend(frames);
    // Apply unsync: insert 0x00 after any 0xFF byte followed by >= 0xE0 or 0x00.
    let mut unsynced = Vec::with_capacity(body.len() + 8);
    for (i, &b) in body.iter().enumerate() {
        unsynced.push(b);
        if b == 0xFF && body.get(i + 1).is_some_and(|&n| n == 0x00 || n >= 0xE0) {
            unsynced.push(0x00);
        }
    }
    let mut tag = id3v2_header(3, unsynced.len());
    tag[5] = 0x80 | 0x40; // unsync + ext header
    tag.extend(unsynced);
    let info = sniff_audio_metadata(&tag).expect("v2.3 ext unsync");
    assert_eq!(info.title.as_deref(), Some("BE Title"));
    assert_eq!(info.performer, None);
    assert_eq!(info.duration, Some(9));
    assert_eq!(info.cover_art.as_deref(), Some(img.as_slice()));
}

#[test]
fn sniffs_id3v24_per_frame_unsync_ext_header_and_vbri_and_info_duration() {
    let mut title = vec![3u8];
    title.extend_from_slice(b"V24");
    let mut f = id3v24_frame(b"TIT2", &title);
    // Frame flag bit 1 (0x0002) sets per-frame unsync, preceded by 4-byte data-length indicator.
    let img = [0xFFu8, 0x00, 0xE0, 0x55];
    let mut apic_raw = vec![0u8];
    apic_raw.extend_from_slice(b"image/jpeg\0");
    apic_raw.push(3);
    apic_raw.push(0);
    apic_raw.extend_from_slice(&img);
    let mut apic_u = Vec::new();
    for (i, &b) in apic_raw.iter().enumerate() {
        apic_u.push(b);
        if b == 0xFF && apic_raw.get(i + 1).is_some_and(|&n| n == 0x00 || n >= 0xE0) {
            apic_u.push(0x00);
        }
    }
    let mut payload = (apic_raw.len() as u32).to_be_bytes().to_vec();
    payload.extend(apic_u);
    let mut apic_frame = id3v24_frame(b"APIC", &payload);
    apic_frame[9] = 0x03; // data length indicator + unsync
    f.extend(apic_frame);

    let mut body = vec![0, 0, 0, 6, 1, 0]; // synchsafe ext header len = 6
    body.extend(f);
    let mut mp3 = id3v2_header(4, body.len());
    mp3[5] = 0x40; // ext header
    mp3.extend(body);
    // MPEG1 Layer III @ 44100 Hz, mono (side info = 17 bytes) + Info tag
    mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0xC0]);
    mp3.extend_from_slice(&[0u8; 17]);
    mp3.extend_from_slice(b"Info");
    mp3.extend_from_slice(&1u32.to_be_bytes());
    mp3.extend_from_slice(&191u32.to_be_bytes()); // ~5s
    let info = sniff_audio_metadata(&mp3).expect("v2.4 info");
    assert_eq!(info.title.as_deref(), Some("V24"));
    assert_eq!(info.duration, Some(5));
    assert_eq!(info.cover_art.as_deref(), Some(img.as_slice()));

    // VBRI header (fixed offset 32 after 4-byte MPEG1 header)
    let mut vbri = vec![0xFF, 0xFB, 0x90, 0x00];
    vbri.extend_from_slice(&[0u8; 32]);
    vbri.extend_from_slice(b"VBRI");
    vbri.extend_from_slice(&[0u8; 10]); // version/delay/quality/bytes
    vbri.extend_from_slice(&383u32.to_be_bytes()); // ~10s
    let vbri_info = sniff_audio_metadata(&vbri).expect("vbri");
    assert_eq!(vbri_info.duration, Some(10));
}

#[test]
fn sniffs_mpeg2_cbr_id3v1_tail_and_respects_boundaries() {
    // MPEG2 Layer III, 64 kbps (idx 8), 22050 Hz (idx 0) -> frame_len = 72 * 64_000 / 22_050 = 208.
    let mut mpeg2 = vec![0xFF, 0xF3, 0x80, 0x00];
    mpeg2.resize(64_000 / 8 * 4, 0);
    // Write a second valid MPEG2 header at frame_len to confirm sync without ID3v2.
    let frame_len = (72u32 * 64_000 / 22_050) as usize;
    mpeg2[frame_len..frame_len + 4].copy_from_slice(&[0xFF, 0xF3, 0x80, 0x00]);
    // Append 128-byte ID3v1 tail (excluded from CBR duration calculation).
    let mut v1 = vec![0u8; 128];
    v1[0..3].copy_from_slice(b"TAG");
    mpeg2.extend(v1);
    let info = sniff_audio_metadata(&mpeg2).expect("mpeg2 + id3v1");
    assert_eq!(info.duration, Some(4));

    // Non-audio media kind skips sniffing completely.
    let mut meta = Metadata::default();
    apply_audio_metadata(
        MediaKind::Document,
        &mut meta,
        &mut Cursor::new(&mpeg2),
        mpeg2.len() as u64,
    );
    assert!(meta.title.is_none() && meta.duration.is_none());
    // Empty and garbage buffers return None safely.
    assert!(sniff_audio_metadata(&[]).is_none());
    assert!(sniff_audio_metadata(b"not audio at all").is_none());
    assert!(synchsafe_u32(&[0x80, 0, 0, 0]).is_none());
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn ogg_audio_page(serial: u32, seq: u32, flags: u8, granule: u64, packets: &[&[u8]]) -> Vec<u8> {
    let mut lacing = Vec::new();
    let mut body = Vec::new();
    for pkt in packets {
        let mut rem = pkt.len();
        while rem >= 255 {
            lacing.push(255u8);
            rem -= 255;
        }
        lacing.push(rem as u8);
        body.extend_from_slice(pkt);
    }
    let mut out = Vec::with_capacity(27 + lacing.len() + body.len());
    out.extend_from_slice(b"OggS\0");
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    out.extend_from_slice(&body);
    out
}

fn flac_picture_block(pic_type: u32, mime: &[u8], img: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&pic_type.to_be_bytes());
    b.extend_from_slice(&(mime.len() as u32).to_be_bytes());
    b.extend_from_slice(mime);
    b.extend_from_slice(&0u32.to_be_bytes()); // desc
    b.extend_from_slice(&[0u8; 16]); // w, h, depth, colors
    b.extend_from_slice(&(img.len() as u32).to_be_bytes());
    b.extend_from_slice(img);
    b
}

#[test]
fn m4a_ilst_extracts_duration_title_artist_and_cover() {
    let ftyp = mp4_box(b"ftyp", b"M4A \0\0\0\0M4A mp42");
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes()); // timescale = 1000
    mvhd[16..20].copy_from_slice(&12_000u32.to_be_bytes()); // duration = 12s
    let mvhd_box = mp4_box(b"mvhd", &mvhd);

    let mut nam_data = 1u32.to_be_bytes().to_vec();
    nam_data.extend_from_slice(&0u32.to_be_bytes());
    nam_data.extend_from_slice(b"Midnight");
    let nam = mp4_box(b"\xa9nam", &mp4_box(b"data", &nam_data));

    let mut art_data = 1u32.to_be_bytes().to_vec();
    art_data.extend_from_slice(&0u32.to_be_bytes());
    art_data.extend_from_slice(b"Kiaro");
    let art = mp4_box(b"\xa9ART", &mp4_box(b"data", &art_data));

    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    let mut covr_data = 13u32.to_be_bytes().to_vec();
    covr_data.extend_from_slice(&0u32.to_be_bytes());
    covr_data.extend_from_slice(&jpeg);
    let covr = mp4_box(b"covr", &mp4_box(b"data", &covr_data));

    let ilst = mp4_box(b"ilst", &[nam, art, covr].concat());
    let mut meta_body = vec![0u8; 4]; // FullBox version+flags
    meta_body.extend_from_slice(&ilst);
    let udta = mp4_box(b"udta", &mp4_box(b"meta", &meta_body));
    let moov = mp4_box(b"moov", &[mvhd_box, udta].concat());

    let mut file = vec![0xAA; 16]; // non-zero offset test
    let start = file.len() as u64;
    let body = [ftyp, moov].concat();
    file.extend_from_slice(&body);
    let mut cur = Cursor::new(&file);
    cur.set_position(start);
    let info = sniff_audio_metadata_reader(&mut cur, body.len() as u64).expect("m4a ilst");
    assert_eq!(info.duration, Some(12));
    assert_eq!(info.title.as_deref(), Some("Midnight"));
    assert_eq!(info.performer.as_deref(), Some("Kiaro"));
    assert_eq!(info.cover_art.as_deref(), Some(jpeg.as_slice()));
}

#[test]
fn ogg_opus_and_vorbis_extract_tags_cover_and_duration() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut opus_head = b"OpusHead\x01\x02".to_vec();
    opus_head.extend_from_slice(&312u16.to_le_bytes()); // pre_skip
    opus_head.extend_from_slice(&48_000u32.to_le_bytes());
    opus_head.extend_from_slice(&[0u8; 3]);

    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x02];
    let pic = flac_picture_block(3, b"image/jpeg", &jpeg);
    let pic_tag = format!("METADATA_BLOCK_PICTURE={}", STANDARD.encode(&pic));
    let comments = [
        b"TITLE=Opus Song".as_slice(),
        b"ARTIST=Ada",
        pic_tag.as_bytes(),
    ];
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for c in comments {
        tags.extend_from_slice(&(c.len() as u32).to_le_bytes());
        tags.extend_from_slice(c);
    }
    let mut opus = ogg_audio_page(1, 0, 0x02, 0, &[&opus_head]);
    opus.extend_from_slice(&ogg_audio_page(1, 1, 0x00, 0, &[&tags]));
    opus.extend_from_slice(&ogg_audio_page(1, 2, 0x04, 312 + 48_000 * 9, &[b"pkt"]));
    let info = sniff_audio_metadata(&opus).expect("ogg opus");
    assert_eq!(info.title.as_deref(), Some("Opus Song"));
    assert_eq!(info.performer.as_deref(), Some("Ada"));
    assert_eq!(info.duration, Some(9));
    assert_eq!(info.cover_art.as_deref(), Some(jpeg.as_slice()));

    // Verify cover skip when want.cover == false.
    let no_cover = sniff_audio_metadata_with_want(
        &mut Cursor::new(&opus),
        opus.len() as u64,
        AudioSniffWant {
            duration: true,
            title: true,
            performer: true,
            cover: false,
        },
    )
    .expect("opus no cover");
    assert!(no_cover.cover_art.is_none());

    // Ogg Vorbis basic tags + duration.
    let mut vorbis_head = b"\x01vorbis".to_vec();
    vorbis_head.extend_from_slice(&0u32.to_le_bytes()); // version
    vorbis_head.push(2); // channels
    vorbis_head.extend_from_slice(&44_100u32.to_le_bytes()); // sample rate at 12..16
    vorbis_head.extend_from_slice(&[0u8; 14]);
    let mut vtags = b"\x03vorbis".to_vec();
    vtags.extend_from_slice(&0u32.to_le_bytes());
    vtags.extend_from_slice(&2u32.to_le_bytes());
    for c in [b"TITLE=Vorbis Track".as_slice(), b"ARTIST=Grace"] {
        vtags.extend_from_slice(&(c.len() as u32).to_le_bytes());
        vtags.extend_from_slice(c);
    }
    let mut vorbis = ogg_audio_page(2, 0, 0x02, 0, &[&vorbis_head]);
    vorbis.extend_from_slice(&ogg_audio_page(2, 1, 0x00, 0, &[&vtags]));
    vorbis.extend_from_slice(&ogg_audio_page(2, 2, 0x04, 44_100 * 7, &[b"pkt"]));
    let vinfo = sniff_audio_metadata(&vorbis).expect("ogg vorbis");
    assert_eq!(vinfo.title.as_deref(), Some("Vorbis Track"));
    assert_eq!(vinfo.performer.as_deref(), Some("Grace"));
    assert_eq!(vinfo.duration, Some(7));
}
