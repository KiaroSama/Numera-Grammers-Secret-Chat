use numera_grammers_secret_chat::export::serialize_json_string;
use numera_grammers_secret_chat::ported::tdexport_json_serialize::serialize_bytes;

#[test]
fn json_string_roundtrips_every_control_and_unicode_separator() {
    for text in [
        (0u8..=31).map(char::from).collect::<String>(),
        "before\u{2028}middle\u{2029}after".into(),
        "فارسی 日本語 👋 \\\"".into(),
    ] {
        let encoded =
            serialize_json_string(&text).expect("serialization must accept valid Rust strings");
        let decoded: String = serde_json::from_str(&encoded).expect("export must be valid JSON");
        assert_eq!(decoded, text);
    }
}

#[test]
fn binary_string_serialization_refuses_invalid_utf8_instead_of_emitting_broken_json() {
    assert!(serialize_bytes(vec![0xff, 0xfe]).is_err());
    let valid = serialize_bytes("سلام".as_bytes().to_vec()).unwrap();
    assert_eq!(serde_json::from_slice::<String>(&valid).unwrap(), "سلام");
}

#[test]
fn html_safe_ported_wrappers_cover_validation_and_action_helpers() {
    use numera_grammers_secret_chat::ported::tdexport_html_safe as html;

    assert_eq!(html::utf8_size("سلام".into()), Ok(8));
    assert_eq!(
        html::is_global_link("https://example.test".into()),
        Ok(true)
    );
    assert_eq!(html::is_global_link("http://a.test".into()), Ok(true));
    assert_eq!(html::is_global_link("ftp://a.test".into()), Ok(false));
    assert_eq!(html::qt_is_space(" ".into()), Ok(true));
    assert_eq!(html::qt_is_space("a".into()), Ok(false));
    assert!(html::qt_is_space("ab".into()).is_err());
    assert_eq!(html::qt_trimmed("  hi\u{a0}".into()), Ok("hi".into()));
    assert_eq!(html::has_encoded_control("a%0ab".into()), Ok(true));
    assert_eq!(html::has_encoded_control("a%20b".into()), Ok(false));
    assert_eq!(
        html::is_strict_target("https://example.test".into()),
        Ok(true)
    );
    assert_eq!(html::is_strict_target(" bad".into()), Ok(false));
    assert_eq!(
        html::safe_message_href("https://example.test/p".into()),
        Ok(Some("https://example.test/p".into()))
    );
    assert_eq!(
        html::safe_message_href("mailto:a@example.test".into()),
        Ok(Some("mailto:a@example.test".into()))
    );
    assert_eq!(
        html::safe_http_href("mailto:a@example.test".into()),
        Ok(None)
    );
    assert_eq!(
        html::safe_http_href("https://example.test".into()),
        Ok(Some("https://example.test".into()))
    );
    assert_eq!(
        html::safe_email_href("a@example.test".into()),
        Ok(Some("mailto:a@example.test".into()))
    );
    assert_eq!(html::safe_email_href("bad".into()), Ok(None));
    assert_eq!(html::safe_email_href("@example.test".into()), Ok(None));
    assert_eq!(
        html::safe_phone_href("+1 (555) 010-2000".into()),
        Ok(Some("tel:+1 (555) 010-2000".into()))
    );
    assert_eq!(html::safe_phone_href("abc".into()), Ok(None));
    assert_eq!(
        html::safe_mention_href("@alice".into(), "https://t.me/".into()),
        Ok(Some("https://t.me/alice".into()))
    );
    assert_eq!(
        html::safe_mention_href("alice".into(), "https://t.me/".into()),
        Ok(None)
    );
    assert_eq!(html::is_ascii_word("abc_1".into(), 2, 10), Ok(true));
    assert_eq!(html::is_ascii_word("a".into(), 2, 10), Ok(false));
    assert_eq!(html::is_unicode_hashtag_word("سلام".into()), Ok(true));
    assert_eq!(html::is_unicode_hashtag_word("123".into()), Ok(false));
    assert_eq!(html::is_hashtag_action("news".into()), Ok(true));
    assert_eq!(html::is_hashtag_action("news@mybot".into()), Ok(true));
    assert_eq!(html::is_hashtag_action("news@a@b".into()), Ok(false));
    assert_eq!(html::is_bot_command_action("start".into()), Ok(true));
    assert_eq!(html::is_bot_command_action("start@mybot".into()), Ok(true));
    assert_eq!(html::is_bot_command_action("start@ab".into()), Ok(false));
    assert_eq!(html::is_cashtag_action("BTC".into()), Ok(true));
    assert_eq!(html::is_cashtag_action("btc".into()), Ok(false));
    assert_eq!(
        html::is_valid_action_value("news".into(), "#".into()),
        Ok(true)
    );
    assert_eq!(
        html::is_valid_action_value("start".into(), "/".into()),
        Ok(true)
    );
    assert_eq!(
        html::is_valid_action_value("BTC".into(), "$".into()),
        Ok(true)
    );
    assert_eq!(
        html::is_valid_action_value("x".into(), "?".into()),
        Ok(false)
    );
    assert_eq!(
        html::safe_action_data("#news".into(), "#".into()),
        Ok(Some("news".into()))
    );
    assert_eq!(html::safe_action_data("#1".into(), "#".into()), Ok(None));
    assert_eq!(html::safe_action_data("news".into(), "#".into()), Ok(None));
    assert_eq!(html::is_ascii_decimal("12345".into()), Ok(true));
    assert_eq!(html::is_ascii_decimal("12a".into()), Ok(false));
    assert_eq!(
        html::safe_relative_emoji_href("img/smile.png".into(), "emoji/".into()),
        Ok(Some("emoji/img/smile.png".into()))
    );
    assert_eq!(
        html::safe_relative_emoji_href("../x".into(), "emoji/".into()),
        Ok(None)
    );
    assert_eq!(html::anchor_token("".into()), Ok("empty".into()));
    assert!(!html::anchor_token("hello".into()).unwrap().is_empty());
    let long_token = html::anchor_token("a".repeat(80)).unwrap();
    assert!(long_token.contains('-'));
}

#[test]
fn json_serialize_ported_wrappers_cover_numbers_dates_objects_and_text_parts() {
    use numera_grammers_secret_chat::ported::tdexport_json_serialize as js;
    use serde_json::{Value, json};

    assert_eq!(js::utf8("hi".into()), Ok(b"hi".to_vec()));
    assert_eq!(js::number(json!(-7)), Ok(b"-7".to_vec()));
    assert_eq!(
        js::number(json!(u64::MAX)),
        Ok(u64::MAX.to_string().into_bytes())
    );
    assert_eq!(js::number(json!(1.5)), Ok(b"1.500000".to_vec()));
    assert_eq!(js::number(json!(true)), Ok(b"1".to_vec()));
    assert_eq!(js::number(json!({"$int": "42"})), Ok(b"42".to_vec()));
    assert_eq!(js::number(json!({"$num": "NaN"})), Ok(b"nan".to_vec()));
    assert_eq!(js::number(json!({"$num": "Infinity"})), Ok(b"inf".to_vec()));
    assert_eq!(
        js::number(json!({"$num": "-Infinity"})),
        Ok(b"-inf".to_vec())
    );
    assert_eq!(js::number(json!({"$num": "-0"})), Ok(b"-0.000000".to_vec()));
    assert_eq!(js::number(json!({"$float": "inf"})), Ok(b"inf".to_vec()));
    assert!(js::number(json!({"$num": "nope"})).is_err());
    assert!(js::number(json!("x")).is_err());
    assert_eq!(js::u64(-1), Ok(u64::MAX.to_string()));
    assert_eq!(
        js::serialize_string("\n\r\t\"\\\u{2028}\u{2029}\0".into()),
        Ok(b"\"\\n\\r\\t\\\"\\\\\\u2028\\u2029\\u0000\"".to_vec())
    );
    let epoch = js::serialize_date(0).unwrap();
    let epoch_str: String = serde_json::from_slice(&epoch).unwrap();
    assert_eq!(epoch_str.len(), 19);
    let later = js::serialize_date(1_700_000_000).unwrap();
    assert_eq!(serde_json::from_slice::<String>(&later).unwrap().len(), 19);
    if cfg!(windows) {
        assert!(js::serialize_date(-1).is_err());
    }
    assert_eq!(js::serialize_date_raw(12345), Ok(b"\"12345\"".to_vec()));
    assert_eq!(js::string_allow_empty("".into()), Ok(Vec::new()));
    assert_eq!(js::string_allow_empty("ok".into()), Ok(b"\"ok\"".to_vec()));
    assert_eq!(js::string_allow_null("".into()), Ok(b"null".to_vec()));
    assert_eq!(js::string_allow_null("ok".into()), Ok(b"\"ok\"".to_vec()));
    assert_eq!(js::indentation(vec![true, false]), Ok(b"  ".to_vec()));

    let obj = js::serialize_object(
        vec![],
        vec!["skip".into(), "keep".into()],
        vec![Vec::new(), b"1".to_vec()],
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&obj).unwrap(),
        json!({"keep": 1})
    );
    let arr = js::serialize_array(vec![false], vec![b"1".to_vec(), b"2".to_vec()]).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&arr).unwrap(),
        json!([1, 2])
    );

    assert_eq!(
        js::serialize_text(vec![], vec![], vec![], vec![], false),
        Ok(b"\"\"".to_vec())
    );
    assert_eq!(
        js::serialize_text(vec![], vec![], vec![], vec![], true),
        Ok(b"[]".to_vec())
    );
    assert_eq!(
        js::serialize_text(vec![], vec![0], vec!["hi".into()], vec!["".into()], false),
        Ok(b"\"hi\"".to_vec())
    );
    let parts = js::serialize_text(
        vec![],
        vec![0, 7, 10, 11, 12, 17, 17, 20],
        vec![
            "a".into(),
            "b".into(),
            "c".into(),
            "d".into(),
            "e".into(),
            "f".into(),
            "g".into(),
            "h".into(),
        ],
        vec![
            "".into(),
            "".into(),
            "rust".into(),
            "https://example.test".into(),
            "42".into(),
            "".into(),
            "1".into(),
            "99".into(),
        ],
        true,
    )
    .unwrap();
    let parsed: Value = serde_json::from_slice(&parts).unwrap();
    let items = parsed.as_array().unwrap();
    assert_eq!(items.len(), 8);
    assert_eq!(items[2]["language"], "rust");
    assert_eq!(items[3]["href"], "https://example.test");
    assert_eq!(items[4]["user_id"], 42);
    assert_eq!(items[5]["collapsed"], false);
    assert_eq!(items[6]["collapsed"], true);
    assert_eq!(items[7]["document_id"], "99");
    assert!(js::serialize_text(vec![], vec![99], vec!["x".into()], vec!["".into()], true).is_err());

    assert_eq!(js::format_username("".into()), Ok("".into()));
    assert_eq!(js::format_username("alice".into()), Ok("@alice".into()));
    assert_eq!(js::format_file_path("a/b".into()), Ok(b"a/b".to_vec()));
}

#[test]
fn protected_fixture_ported_boundary_checks_binding_and_mutations() {
    use numera_grammers_secret_chat::ported::protected::{protected_fixture, validate_binding};
    use serde_json::json;

    let valid = json!({"user_id": 1, "auth_key_id": 2, "dc_id": 4});
    assert_eq!(validate_binding(valid.clone()), Ok(()));
    assert_eq!(
        validate_binding(json!({"user_id": 1, "auth_key_id": u64::MAX, "dc_id": 1})),
        Ok(())
    );
    assert!(validate_binding(json!("bad")).is_err());
    assert!(validate_binding(json!({"user_id": 1, "auth_key_id": 2})).is_err());
    assert!(validate_binding(json!({"user_id": 0, "auth_key_id": 2, "dc_id": 4})).is_err());
    assert!(validate_binding(json!({"user_id": 1, "auth_key_id": 0, "dc_id": 4})).is_err());
    assert!(validate_binding(json!({"user_id": 1, "auth_key_id": 2, "dc_id": 0})).is_err());
    assert!(validate_binding(json!({"user_id": 1, "auth_key_id": 2, "dc_id": 1001})).is_err());

    let ok = protected_fixture(valid.clone(), "".into()).unwrap();
    assert_eq!(ok["format"], 1);
    assert_eq!(ok["suspended"], false);
    assert_eq!(ok["chat"]["id"], 7);
    assert!(protected_fixture(valid.clone(), "ordinary".into()).is_err());
    assert!(
        protected_fixture(valid.clone(), "queue".into())
            .unwrap_err()
            .contains("[chat 7]")
    );
    assert!(protected_fixture(valid.clone(), "extra".into()).is_err());
    assert!(protected_fixture(valid.clone(), "bad_counter".into()).is_err());
    assert!(protected_fixture(valid, "wrong_id".into()).is_err());
    assert!(
        protected_fixture(
            json!({"user_id": 0, "auth_key_id": 2, "dc_id": 4}),
            "".into()
        )
        .is_err()
    );
}

#[test]
fn qt_jpeg_ported_wrappers_cover_metadata_density_comments_and_bounds() {
    use numera_grammers_secret_chat::ported::tdexport_qt_jpeg as jpeg;
    use serde_json::json;

    fn push_segment(out: &mut Vec<u8>, marker: u8, payload: &[u8]) {
        out.extend([0xff, marker]);
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(payload);
    }

    let mut data = vec![0xff, 0xd8, 0xff];
    push_segment(&mut data, 0xe0, b"JFIF\0\x01\x02\x01\x00\x60\x00\x60");
    push_segment(&mut data, 0xe0, b"JFIF\0\x01\x02\x02\x00\x1e\x00\x28");
    push_segment(&mut data, 0xe0, b"JFIF\0\x01\x02\x00\x00\x10\x00\x10");
    let mut icc = b"ICC_PROFILE\0\x01\x01".to_vec();
    icc.extend(std::iter::repeat_n(0x42u8, 140));
    push_segment(&mut data, 0xe2, &icc);
    data.extend([0xff, 0xda, 0x00, 0x02]);
    assert_eq!(
        jpeg::source_metadata(data),
        Ok(json!({
            "$tuple": [
                {"$tuple": [3000, 4000]},
                {"$bytes": vec![0x42u8; 140]}
            ]
        }))
    );

    assert_eq!(
        jpeg::density_fields(2835, 2835),
        Ok(json!({"$tuple": [1, 72, 72]}))
    );
    assert_eq!(
        jpeg::density_fields(10_000_000_000, 10_000_000_000),
        Ok(json!({"$tuple": [2, 100_000_000, 100_000_000]}))
    );
    assert_eq!(
        jpeg::density_fields(19_685_039_370, 19_685_039_370),
        Ok(json!({"$tuple": [1, 500_000_000, 500_000_000]}))
    );

    let mut com_data = vec![0xff, 0xd8];
    push_segment(&mut com_data, 0xe1, b"skip");
    push_segment(&mut com_data, 0xfe, b"Beta: two");
    push_segment(&mut com_data, 0xfe, b"plain text");
    push_segment(&mut com_data, 0xfe, b"Author: Alice");
    com_data.extend([0xff, 0xda, 0x00, 0x02]);
    let comments = jpeg::source_comments(com_data).unwrap();
    let idx_author = comments
        .windows(b"Author: Alice".len())
        .position(|w| w == b"Author: Alice")
        .unwrap();
    let idx_beta = comments
        .windows(b"Beta: two".len())
        .position(|w| w == b"Beta: two")
        .unwrap();
    let idx_desc = comments
        .windows(b"Description: plain text".len())
        .position(|w| w == b"Description: plain text")
        .unwrap();
    assert!(idx_author < idx_beta && idx_beta < idx_desc);

    assert_eq!(jpeg::desktop_thumb(vec![], 0, 8, None), Ok(None));
    assert_eq!(jpeg::desktop_thumb(vec![], 8, -1, None), Ok(None));
    assert_eq!(jpeg::desktop_thumb(vec![], 70_000, 8, None), Ok(None));
    assert_eq!(jpeg::desktop_thumb(vec![], 20_000, 20_000, None), Ok(None));
    let src = include_bytes!("fixtures/tdexport_icc/adobe-thumbnail.source.jpg");
    let thumb = jpeg::desktop_thumb(src.to_vec(), 8, 8, Some(75))
        .unwrap()
        .unwrap();
    assert!(thumb.starts_with(&[0xff, 0xd8]));
}
