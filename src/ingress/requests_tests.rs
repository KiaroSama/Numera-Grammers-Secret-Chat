use super::*;
use grammers_tl_types::Serializable;

fn tl_wrap_raw(constructor_id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&constructor_id.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn tl_string(value: &str) -> Vec<u8> {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    if bytes.len() < 254 {
        out.push(bytes.len() as u8);
    } else {
        out.push(254);
        out.push((bytes.len() & 0xff) as u8);
        out.push(((bytes.len() >> 8) & 0xff) as u8);
        out.push(((bytes.len() >> 16) & 0xff) as u8);
    }
    out.extend_from_slice(bytes);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out
}

#[test]
fn inspect_unwraps_all_supported_wrappers_and_classifies_targets() {
    let ping = tl::functions::Ping { ping_id: 42 }.to_bytes();
    let get_state = tl::functions::updates::GetState {}.to_bytes();
    let recv_q = tl::functions::messages::ReceivedQueue { max_qts: 77 }.to_bytes();
    let get_diff = tl::functions::updates::GetDifference {
        pts: 1,
        pts_limit: None,
        pts_total_limit: None,
        date: 2,
        qts: 3,
        qts_limit: None,
    }
    .to_bytes();
    let get_ch_diff = tl::functions::updates::GetChannelDifference {
        force: false,
        channel: tl::enums::InputChannel::Empty,
        filter: tl::enums::ChannelMessagesFilter::Empty,
        pts: 4,
        limit: 10,
    }
    .to_bytes();
    let other = tl::functions::help::GetConfig {}.to_bytes();

    assert!(matches!(inspect(&ping), Ok(Request::Ping(42))));
    assert!(matches!(inspect(&get_state), Ok(Request::State)));
    assert!(matches!(inspect(&recv_q), Ok(Request::Queue(77))));
    assert!(matches!(inspect(&get_diff), Ok(Request::Difference(_))));
    assert!(matches!(inspect(&get_ch_diff), Ok(Request::Channel(_))));
    assert!(matches!(inspect(&other), Ok(Request::Other)));

    // InvokeWithoutUpdates
    let w = tl_wrap_raw(
        tl::functions::InvokeWithoutUpdates::<TailPos>::CONSTRUCTOR_ID,
        &ping,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InvokeWithLayer
    let mut payload = 237i32.to_le_bytes().to_vec();
    payload.extend_from_slice(&get_state);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithLayer::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::State)));

    // InvokeAfterMsg
    let mut payload = 99i64.to_le_bytes().to_vec();
    payload.extend_from_slice(&recv_q);
    let w = tl_wrap_raw(
        tl::functions::InvokeAfterMsg::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Queue(77))));

    // InvokeAfterMsgs
    let mut payload = 0x1cb5_c415u32.to_le_bytes().to_vec();
    payload.extend_from_slice(&2u32.to_le_bytes());
    payload.extend_from_slice(&1i64.to_le_bytes());
    payload.extend_from_slice(&2i64.to_le_bytes());
    payload.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InvokeAfterMsgs::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InvokeWithTakeout
    let mut payload = 55i64.to_le_bytes().to_vec();
    payload.extend_from_slice(&other);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithTakeout::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Other)));

    // InitConnection plain (with >=254-byte string to exercise long TL string header)
    let long_model = "M".repeat(260);
    let mut init_plain = 0u32.to_le_bytes().to_vec();
    init_plain.extend_from_slice(&12345i32.to_le_bytes());
    init_plain.extend(tl_string(&long_model));
    for s in ["sys", "app", "en", "", "en"] {
        init_plain.extend(tl_string(s));
    }
    init_plain.extend_from_slice(&get_state);
    let w = tl_wrap_raw(
        tl::functions::InitConnection::<TailPos>::CONSTRUCTOR_ID,
        &init_plain,
    );
    assert!(matches!(inspect(&w), Ok(Request::State)));

    // InitConnection with InputClientProxy (flag 1)
    let mut init_proxy = 1u32.to_le_bytes().to_vec();
    init_proxy.extend_from_slice(&12345i32.to_le_bytes());
    for s in ["dev", "sys", "app", "en", "", "en"] {
        init_proxy.extend(tl_string(s));
    }
    init_proxy.extend_from_slice(&0x7558_8b3fu32.to_le_bytes());
    init_proxy.extend(tl_string("127.0.0.1"));
    init_proxy.extend_from_slice(&1080i32.to_le_bytes());
    init_proxy.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InitConnection::<TailPos>::CONSTRUCTOR_ID,
        &init_proxy,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InitConnection with params JSONValue (flag 2 fallback)
    let init_params = tl::functions::InitConnection {
        api_id: 12345,
        device_model: "dev".into(),
        system_version: "sys".into(),
        app_version: "app".into(),
        system_lang_code: "en".into(),
        lang_pack: String::new(),
        lang_code: "en".into(),
        proxy: None,
        params: Some(tl::enums::Jsonvalue::JsonNull),
        query: tl::functions::Ping { ping_id: 99 },
    }
    .to_bytes();
    assert!(matches!(inspect(&init_params), Ok(Request::Ping(99))));

    // InvokeWithMessagesRange (range is boxed MessageRange = ctor(4) + min_id(4) + max_id(4))
    let mut payload = tl::types::MessageRange::CONSTRUCTOR_ID
        .to_le_bytes()
        .to_vec();
    payload.extend_from_slice(&1i32.to_le_bytes());
    payload.extend_from_slice(&2i32.to_le_bytes());
    payload.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithMessagesRange::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InvokeWithBusinessConnection
    let mut payload = tl_string("biz-1");
    payload.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithBusinessConnection::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InvokeWithGooglePlayIntegrity
    let mut payload = tl_string("nonce");
    payload.extend(tl_string("token"));
    payload.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithGooglePlayIntegrity::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InvokeWithApnsSecret
    let mut payload = tl_string("nonce");
    payload.extend(tl_string("secret"));
    payload.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithApnsSecret::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));

    // InvokeWithReCaptcha
    let mut payload = tl_string("captcha");
    payload.extend_from_slice(&ping);
    let w = tl_wrap_raw(
        tl::functions::InvokeWithReCaptcha::<TailPos>::CONSTRUCTOR_ID,
        &payload,
    );
    assert!(matches!(inspect(&w), Ok(Request::Ping(42))));
}

#[test]
fn inspect_rejects_oversize_deep_nesting_containers_and_malformed_wrappers() {
    let huge = vec![0u8; 4 * 1024 * 1024 + 1];
    assert_eq!(inspect(&huge).err(), Some(Error::Capacity));

    // Too deeply nested (9 wrappers > limit 8).
    let mut deep = tl::functions::Ping { ping_id: 1 }.to_bytes();
    for _ in 0..9 {
        deep = tl_wrap_raw(
            tl::functions::InvokeWithoutUpdates::<TailPos>::CONSTRUCTOR_ID,
            &deep,
        );
    }
    assert_eq!(inspect(&deep).err(), Some(Error::IngressUnavailable));

    // Unknown and forbidden container constructor IDs.
    for bad_id in [0xdead_beefu32, 0x3072_cfa1u32, 0x73f1_f8dcu32] {
        assert_eq!(
            inspect(&bad_id.to_le_bytes()).err(),
            Some(Error::IngressUnavailable)
        );
    }

    // Bad InvokeAfterMsgs vector magic and truncated vector.
    let mut bad_vec = 0u32.to_le_bytes().to_vec();
    bad_vec.extend_from_slice(&0u32.to_le_bytes());
    let w = tl_wrap_raw(
        tl::functions::InvokeAfterMsgs::<TailPos>::CONSTRUCTOR_ID,
        &bad_vec,
    );
    assert_eq!(inspect(&w).err(), Some(Error::IngressUnavailable));

    let mut trunc_vec = 0x1cb5_c415u32.to_le_bytes().to_vec();
    trunc_vec.extend_from_slice(&5u32.to_le_bytes());
    let w = tl_wrap_raw(
        tl::functions::InvokeAfterMsgs::<TailPos>::CONSTRUCTOR_ID,
        &trunc_vec,
    );
    assert_eq!(inspect(&w).err(), Some(Error::IngressUnavailable));

    // Bad TL string prefix 255 in business connection wrapper.
    let bad_str = [255u8, 0, 0, 0];
    let w = tl_wrap_raw(
        tl::functions::InvokeWithBusinessConnection::<TailPos>::CONSTRUCTOR_ID,
        &bad_str,
    );
    assert_eq!(inspect(&w).err(), Some(Error::IngressUnavailable));

    // Unknown flag bits on GetDifference, GetChannelDifference, InitConnection.
    let mut bad_diff = tl::functions::updates::GetDifference {
        pts: 1,
        pts_limit: None,
        pts_total_limit: None,
        date: 2,
        qts: 3,
        qts_limit: None,
    }
    .to_bytes();
    bad_diff[4] = 0x80;
    assert_eq!(inspect(&bad_diff).err(), Some(Error::IngressUnavailable));

    let mut bad_ch = tl::functions::updates::GetChannelDifference {
        force: false,
        channel: tl::enums::InputChannel::Empty,
        filter: tl::enums::ChannelMessagesFilter::Empty,
        pts: 1,
        limit: 1,
    }
    .to_bytes();
    bad_ch[4] = 0x80;
    assert_eq!(inspect(&bad_ch).err(), Some(Error::IngressUnavailable));

    let mut bad_init = tl_wrap_raw(
        tl::functions::InitConnection::<TailPos>::CONSTRUCTOR_ID,
        &0x80u32.to_le_bytes(),
    );
    bad_init.extend_from_slice(&[0u8; 8]);
    assert_eq!(inspect(&bad_init).err(), Some(Error::IngressUnavailable));
}

#[test]
fn decode_rejects_trailing_bytes_and_tail_pos_errors() {
    let ping = tl::functions::Ping { ping_id: 7 }.to_bytes();
    let args = &ping[4..];
    assert!(decode::<tl::functions::Ping>(args).is_ok());
    let mut with_tail = args.to_vec();
    with_tail.push(0);
    assert_eq!(
        decode::<tl::functions::Ping>(&with_tail).err(),
        Some(Error::IngressUnavailable)
    );
    let mut cursor = tl::deserialize::Cursor::from_slice(&[]);
    assert!(TailPos::deserialize(&mut cursor).is_err());
}
