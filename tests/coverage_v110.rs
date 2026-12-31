#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use numera_grammers_secret_chat::{
    export as compat,
    media::{self, FileSource, MediaKind, TransferDirection, sniff_audio_metadata},
    ported::{tdexport_html_qurl, tdexport_model_format},
    protocol as helpers,
};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[test]
fn ported_tdexport_model_format_full_coverage() {
    assert_eq!(
        tdexport_model_format::fill_left("7".into(), 3, "0".into()).unwrap(),
        "007"
    );
    assert_eq!(
        tdexport_model_format::fill_left("hello".into(), 2, "0".into()).unwrap(),
        "hello"
    );
    assert_eq!(
        tdexport_model_format::number_to_string(json!(42), 4, "0".into()).unwrap(),
        "0042"
    );
    assert_eq!(
        tdexport_model_format::number_to_string(json!(3.5), 0, "0".into()).unwrap(),
        "3.500000"
    );
    assert_eq!(
        tdexport_model_format::format_date_time(0, true, ".".into(), ":".into(), " ".into(), 0,)
            .unwrap(),
        ""
    );
    let dt_utc = tdexport_model_format::format_date_time(
        86_400,
        true,
        ".".into(),
        ":".into(),
        " ".into(),
        0,
    )
    .unwrap();
    assert!(dt_utc.contains("1970") && dt_utc.contains("UTC+00:00"));
    let dt_pos = tdexport_model_format::format_date_time(
        1_700_000_000,
        true,
        "-".into(),
        ":".into(),
        "T".into(),
        12_600,
    )
    .unwrap();
    assert!(dt_pos.contains("+03:30"));
    let dt_neg = tdexport_model_format::format_date_time(
        1_700_000_000,
        false,
        "/".into(),
        ":".into(),
        " ".into(),
        -18_000,
    )
    .unwrap();
    assert!(!dt_neg.contains("UTC"));

    assert_eq!(tdexport_model_format::format_file_size(0).unwrap(), "0 B");
    assert_eq!(
        tdexport_model_format::format_file_size(512).unwrap(),
        "512 B"
    );
    assert!(
        tdexport_model_format::format_file_size(2048)
            .unwrap()
            .ends_with("KB")
    );
    assert!(
        tdexport_model_format::format_file_size(5 * 1_048_576)
            .unwrap()
            .ends_with("MB")
    );
    assert_eq!(tdexport_model_format::format_duration(5).unwrap(), "00:05");
    assert_eq!(
        tdexport_model_format::format_duration(125).unwrap(),
        "02:05"
    );
    assert_eq!(
        tdexport_model_format::format_duration(3661).unwrap(),
        "1:01:01"
    );
    assert_eq!(
        tdexport_model_format::format_image_size_text(640, 480).unwrap(),
        "640×480"
    );

    for code in [
        "USD", "EUR", "GBP", "JPY", "RUB", "ILS", "CHF", "CNY", "CAD", "AUD", "BRL", "INR", "KRW",
        "TRY", "UAH", "ZZZ",
    ] {
        let rule = tdexport_model_format::lookup_currency_rule(code.into()).unwrap();
        assert!(rule.is_object());
        let formatted = tdexport_model_format::format_money_amount(12345, code.into()).unwrap();
        assert!(!formatted.is_empty());
        let neg =
            tdexport_model_format::fill_amount_and_currency(-10000, code.into(), true).unwrap();
        assert!(neg.starts_with('−'));
    }
    assert!(
        tdexport_model_format::fill_amount_and_currency(1500, "XTR".into(), false)
            .unwrap()
            .starts_with('⭐')
    );
    assert!(
        tdexport_model_format::format_with_separators(12345.67, 2, ".".into(), ",".into())
            .unwrap()
            .contains("12,345.67")
    );
    assert!(
        tdexport_model_format::format_with_separators(1.0, -1, ".".into(), ",".into()).is_err()
    );

    let countries = tdexport_model_format::countries_from_tl(vec![
        json!({
            "hidden": true,
            "default_name": "Hidden",
            "iso2": "HH",
            "country_codes": []
        }),
        json!({
            "hidden": false,
            "default_name": "United States",
            "iso2": "US",
            "country_codes": [{
                "country_code": "1",
                "prefixes": [],
                "patterns": ["XXX XXX XXXX"]
            }]
        }),
    ])
    .unwrap();
    assert_eq!(countries.len(), 1);
    let phones =
        tdexport_model_format::format_phone_sequence(vec![countries], vec!["+15056456235".into()])
            .unwrap();
    assert_eq!(phones.len(), 1);
    assert!(phones[0].contains("505"));
    assert!(tdexport_model_format::format_phone_sequence(vec![], vec!["1".into()]).is_err());
}

#[test]
fn ported_tdexport_html_qurl_and_export_compat_full_coverage() {
    let parsed =
        tdexport_html_qurl::parse_strict("https://user:pass@example.com:8443/path?a=1#frag".into())
            .unwrap();
    assert_eq!(parsed["valid"], true);
    let encoded = tdexport_html_qurl::to_encoded(parsed).unwrap();
    assert!(encoded.contains("example.com:8443/path?a=1#frag"));

    assert_eq!(
        tdexport_html_qurl::parse_strict("https://[::1]:8080/".into()).unwrap()["valid"],
        true
    );
    assert!(tdexport_html_qurl::to_encoded(json!("not-a-dict")).is_err());
    assert!(tdexport_html_qurl::to_encoded(json!({"unknown_key": 1})).is_err());
    assert!(tdexport_html_qurl::to_encoded(json!({"scheme": 123})).is_err());
    assert!(tdexport_html_qurl::to_encoded(json!({"host": 123})).is_err());
    assert!(tdexport_html_qurl::to_encoded(json!({"path": 123})).is_err());
    assert!(
        tdexport_html_qurl::to_encoded(json!({"host": "a.test", "port": -1}))
            .unwrap()
            .contains("a.test")
    );
    assert!(
        tdexport_html_qurl::to_encoded(json!({"host": "a.test", "port": {"$int": "90"}}))
            .unwrap()
            .contains(":90")
    );

    assert_eq!(
        compat::escape_html_text("a&b<c>d\"e'f").unwrap(),
        "a&amp;b&lt;c&gt;d&quot;e&apos;f"
    );
    assert!(
        compat::safe_http_href("https://example.com")
            .unwrap()
            .is_some()
    );
    assert!(
        compat::safe_http_href("javascript:alert(1)")
            .unwrap()
            .is_none()
    );
    assert!(
        compat::parse_strict_qurl("https://example.com/a")
            .unwrap()
            .starts_with("https://example.com")
    );
    assert!(!compat::mime_first_glob("image/png").unwrap().is_empty());
    assert!(
        compat::format_amount_and_currency(500, "USD", true)
            .unwrap()
            .contains("5")
    );
    assert_eq!(compat::serialize_json_string("hi\n").unwrap(), "\"hi\\n\"");
    let meta = compat::jpeg_source_metadata(&[0xff, 0xd8, 0xff, 0xd9]).unwrap();
    assert!(meta.get("$tuple").is_some());
    let (out_pixels, out_profile) =
        compat::convert_icc_to_srgb(&[0, 0, 0], &[1, 1, 3], &[]).unwrap();
    assert_eq!(out_pixels, vec![0, 0, 0]);
    assert!(out_profile.is_empty());
    assert!(compat::convert_icc_to_srgb(&[0, 0, 0], &[1, 1, 2], &[]).is_err());
}

#[test]
fn protocol_helpers_comprehensive_coverage() {
    let key = helpers::generate_secret_bytes().unwrap();
    let fp = helpers::key_fingerprint(&key).unwrap();
    assert!(helpers::verify_dh_fingerprint(7, &key, fp).is_ok());
    assert!(helpers::verify_dh_fingerprint(7, &key, fp ^ 1).is_err());

    let padded = helpers::pad_payload(b"hello secret").unwrap();
    let msg_key = helpers::compute_msg_key(&key, &padded, 0).unwrap();
    let (aes_key, aes_iv) = helpers::derive_keys(&key, &msg_key, 0).unwrap();
    assert_ne!(aes_key, [0u8; 32]);
    assert_ne!(aes_iv, [0u8; 32]);

    let frame = helpers::encrypt_frame(&key, b"hello secret", 0).unwrap();
    let plain = helpers::decrypt_frame(&key, &frame, 0).unwrap();
    assert_eq!(plain, b"hello secret");
    assert!(helpers::encrypt_frame(&[0u8; 16], b"bad", 0).is_err());
    assert!(helpers::decrypt_frame(&key, &[0u8; 4], 0).is_err());

    assert!(helpers::unwrap_frame(&[1, 2, 3], Some(7)).is_err());
    assert!(helpers::outgoing_layer(144).unwrap() >= 46);
    assert!(helpers::raise_remote_layer(46, 144).unwrap() >= 144);
    assert!(helpers::require_supported_layer(7, 144).is_ok());
    assert!(helpers::require_supported_layer(7, 1).is_err());

    let viz = helpers::key_visualization(&key[..36]).unwrap();
    assert!(viz.is_object());
    assert!(!helpers::rekey_collision(10, 20).unwrap().is_empty());
    assert!(!helpers::rekey_collision(20, 10).unwrap().is_empty());
    assert!(!helpers::rekey_collision(10, 10).unwrap().is_empty());

    assert!(helpers::check_dh_config(2, &[0x05; 8], Some(7)).is_err());
    assert!(helpers::check_peer_value(&[1], &[0x17; 8], Some(7)).is_err());
    assert!(helpers::dh_public_value(&[2], &[0], &[17]).is_err());
    assert!(
        !helpers::dh_public_value(&[2], &[5], &[23])
            .unwrap()
            .is_empty()
    );
    assert!(helpers::dh_shared_key(&[2], &[0], &[23], Some(7)).is_err());

    let desc = helpers::describe_protocol_error("ParameterRejected", Some(7), "bad").unwrap();
    assert!(desc.is_some());
    assert!(helpers::validate_protected_binding(json!({})).is_err());
    assert!(helpers::secret_entities_from_plain(json!([]), 144).is_ok());
}

#[test]
fn audio_containers_edge_cases_and_progress_observer() {
    // Truncated / malformed M4A yields no metadata.
    let bad_m4a = b"\x00\x00\x00\x10ftypisom".to_vec();
    assert_eq!(sniff_audio_metadata(&bad_m4a), None);

    // M4A mvhd v1 (64-bit) with PNG covr atom.
    let mut mvhd_v1 = vec![1, 0, 0, 0]; // version 1
    mvhd_v1.extend_from_slice(&0u64.to_le_bytes()); // creation
    mvhd_v1.extend_from_slice(&0u64.to_le_bytes()); // mod
    mvhd_v1.extend_from_slice(&1000u32.to_be_bytes()); // timescale
    mvhd_v1.extend_from_slice(&7000u64.to_be_bytes()); // duration = 7s
    mvhd_v1.resize(112, 0);
    let box_of = |tag: &[u8; 4], body: &[u8]| {
        let mut b = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(tag);
        b.extend_from_slice(body);
        b
    };
    let mut data_atom = vec![0, 0, 0, 14, 0, 0, 0, 0]; // type 14 = PNG
    data_atom.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let covr = box_of(b"covr", &box_of(b"data", &data_atom));
    let ilst = box_of(b"ilst", &covr);
    let mut meta_body = vec![0, 0, 0, 0];
    meta_body.extend(ilst);
    let udta = box_of(b"udta", &box_of(b"meta", &meta_body));
    let mut moov_body = box_of(b"mvhd", &mvhd_v1);
    moov_body.extend(udta);
    let mut m4a = box_of(b"ftyp", b"isom\0\0\0\0");
    m4a.extend(box_of(b"moov", &moov_body));
    let meta = sniff_audio_metadata(&m4a).unwrap();
    assert_eq!(meta.duration, Some(7));
    assert!(meta.cover_art.is_some());

    // Multi-page Ogg Vorbis with invalid base64 METADATA_BLOCK_PICTURE.
    let page = |serial: u32, flags: u8, granule: u64, payload: &[u8]| {
        let mut p = b"OggS\0".to_vec();
        p.push(flags);
        p.extend_from_slice(&granule.to_le_bytes());
        p.extend_from_slice(&serial.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.push(1);
        p.push(payload.len() as u8);
        p.extend_from_slice(payload);
        p
    };
    let mut vorbis_id = b"\x01vorbis".to_vec();
    vorbis_id.extend_from_slice(&0u32.to_le_bytes());
    vorbis_id.push(2);
    vorbis_id.extend_from_slice(&44_100u32.to_le_bytes());
    vorbis_id.extend_from_slice(&[0u8; 13]);
    let mut vc = b"\x03vorbis".to_vec();
    vc.extend_from_slice(&0u32.to_le_bytes());
    vc.extend_from_slice(&2u32.to_le_bytes());
    for tag in [
        b"TITLE=Song".as_slice(),
        b"METADATA_BLOCK_PICTURE=!!!".as_slice(),
    ] {
        vc.extend_from_slice(&(tag.len() as u32).to_le_bytes());
        vc.extend_from_slice(tag);
    }
    let mut ogg = page(9, 0x02, 0, &vorbis_id);
    ogg.extend(page(9, 0x00, 0, &vc));
    ogg.extend(page(9, 0x04, 44_100 * 5, b"\x02data"));
    let om = sniff_audio_metadata(&ogg).unwrap();
    assert_eq!(om.title.as_deref(), Some("Song"));
    assert_eq!(om.duration, Some(5));

    // Transfer progress scope emits events cleanly.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(media::scope_transfer_progress(
        move |ev: media::TransferProgress| {
            sink.lock().unwrap().push((ev.direction, ev.bytes_done));
        },
        async {
            assert!(matches!(
                FileSource::Bytes {
                    data: vec![1, 2, 3],
                    name: "a.bin".into(),
                }
                .open()
                .unwrap()
                .size,
                3
            ));
            media::note_transfer_progress();
            let _ = (TransferDirection::Upload, MediaKind::Audio);
        },
    ));
    assert!(seen.lock().unwrap().is_empty());
}
