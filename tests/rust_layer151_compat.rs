//! Regression tests for Layer 151+ incoming TL compatibility constructors,
//! non-secret unknown-constructor diagnostics, and protocol pause reasons.
#![allow(clippy::unwrap_used)]

use numera_grammers_secret_chat::{
    Serializable,
    custody::{CustodyLimits, CustodyStorage, PauseReason},
    enums,
    error::Error,
    framing,
    storage::{MemoryStorage, State, Storage, StoreMode},
    types, wire,
};

fn push_bytes(out: &mut Vec<u8>, data: &[u8]) {
    let len = data.len();
    assert!(len < 254);
    out.push(len as u8);
    out.extend_from_slice(data);
    let pad = (4 - (1 + len) % 4) % 4;
    out.extend(std::iter::repeat_n(0u8, pad));
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_bytes(out, s.as_bytes());
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn wrap_layer_151(message_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // decryptedMessageLayer#1be31789
    push_u32(&mut out, 0x1be3_1789);
    push_bytes(&mut out, &[7u8; 31]);
    push_i32(&mut out, 151);
    push_i32(&mut out, 0);
    push_i32(&mut out, 1);
    out.extend_from_slice(message_bytes);
    out
}

fn decrypted_message_with_media(media_bytes: &[u8], entities: &[Vec<u8>]) -> Vec<u8> {
    let mut msg = Vec::new();
    // decryptedMessage#91cc4674
    push_u32(&mut msg, 0x91cc_4674);
    let flags: u32 = (1 << 9) | if entities.is_empty() { 0 } else { 1 << 7 };
    push_u32(&mut msg, flags);
    push_i64(&mut msg, 42);
    push_i32(&mut msg, 0);
    push_str(&mut msg, "hello");
    msg.extend_from_slice(media_bytes);
    if !entities.is_empty() {
        push_u32(&mut msg, 0x1cb5_c415); // vector
        push_u32(&mut msg, entities.len() as u32);
        for e in entities {
            msg.extend_from_slice(e);
        }
    }
    msg
}

fn external_document(thumb: &[u8], attrs: &[Vec<u8>]) -> Vec<u8> {
    let mut doc = Vec::new();
    // decryptedMessageMediaExternalDocument#fa95b0dd
    push_u32(&mut doc, 0xfa95_b0dd);
    push_i64(&mut doc, 100);
    push_i64(&mut doc, 200);
    push_i32(&mut doc, 1_700_000_000);
    push_str(&mut doc, "image/webp");
    push_i32(&mut doc, 12_345);
    doc.extend_from_slice(thumb);
    push_i32(&mut doc, 4);
    push_u32(&mut doc, 0x1cb5_c415);
    push_u32(&mut doc, attrs.len() as u32);
    for a in attrs {
        doc.extend_from_slice(a);
    }
    doc
}

#[test]
fn layer151_external_document_with_modern_nested_constructors_decodes() {
    // photoStrippedSize#e0b0bc2e
    let mut stripped = Vec::new();
    push_u32(&mut stripped, 0xe0b0_bc2e);
    push_str(&mut stripped, "i");
    push_bytes(&mut stripped, &[1, 16, 16, 0xaa, 0xbb]);

    // inputStickerSetID#9de7a269
    let mut set_id = Vec::new();
    push_u32(&mut set_id, 0x9de7_a269);
    push_i64(&mut set_id, 11);
    push_i64(&mut set_id, 22);

    // maskCoords#aed6dbb2
    let mut mask_coords = Vec::new();
    push_u32(&mut mask_coords, 0xaed6_dbb2);
    push_i32(&mut mask_coords, 0);
    push_f64(&mut mask_coords, 0.1);
    push_f64(&mut mask_coords, 0.2);
    push_f64(&mut mask_coords, 1.0);

    // documentAttributeSticker#6319d612 (flags.0 = mask_coords, flags.1 = mask)
    let mut sticker = Vec::new();
    push_u32(&mut sticker, 0x6319_d612);
    push_u32(&mut sticker, (1 << 0) | (1 << 1));
    push_str(&mut sticker, "😀");
    sticker.extend_from_slice(&set_id);
    sticker.extend_from_slice(&mask_coords);

    // documentAttributeVideo#43c57c48 (supports_streaming=flags.1, video_codec=flags.5)
    let mut video = Vec::new();
    push_u32(&mut video, 0x43c5_7c48);
    push_u32(&mut video, (1 << 1) | (1 << 5));
    push_f64(&mut video, 2.5);
    push_i32(&mut video, 320);
    push_i32(&mut video, 240);
    push_str(&mut video, "h264");

    // documentAttributeCustomEmoji#fd149899
    let mut custom_emoji = Vec::new();
    push_u32(&mut custom_emoji, 0xfd14_9899);
    push_u32(&mut custom_emoji, 1 << 0);
    push_str(&mut custom_emoji, "⭐");
    custom_emoji.extend_from_slice(&set_id);

    // documentAttributeHasStickers#9801d2f7
    let mut has_stickers = Vec::new();
    push_u32(&mut has_stickers, 0x9801_d2f7);

    // messageEntityBlockquote#f1ccaaac (collapsed=flags.0)
    let mut blockquote = Vec::new();
    push_u32(&mut blockquote, 0xf1cc_aaac);
    push_u32(&mut blockquote, 1 << 0);
    push_i32(&mut blockquote, 0);
    push_i32(&mut blockquote, 5);

    // messageEntityMentionName#dc7b1140
    let mut mention_name = Vec::new();
    push_u32(&mut mention_name, 0xdc7b_1140);
    push_i32(&mut mention_name, 0);
    push_i32(&mut mention_name, 5);
    push_i64(&mut mention_name, 999);

    let media = external_document(&stripped, &[sticker, video, custom_emoji, has_stickers]);
    let msg = decrypted_message_with_media(&media, &[blockquote, mention_name]);
    let body = wrap_layer_151(&msg);

    let unwrapped = framing::unwrap(&body).expect("layer 151 nested constructors must decode");
    assert_eq!(unwrapped.layer, 151);
}

#[test]
fn layer151_photo_sizes_and_modern_entities_decode() {
    // photoSize#75c78e60
    let mut photo_size = Vec::new();
    push_u32(&mut photo_size, 0x75c7_8e60);
    push_str(&mut photo_size, "m");
    push_i32(&mut photo_size, 320);
    push_i32(&mut photo_size, 240);
    push_i32(&mut photo_size, 4096);

    let mut phone = Vec::new();
    push_u32(&mut phone, 0x9b69_e34b);
    push_i32(&mut phone, 0);
    push_i32(&mut phone, 5);

    let mut cashtag = Vec::new();
    push_u32(&mut cashtag, 0x4c4e_743f);
    push_i32(&mut cashtag, 0);
    push_i32(&mut cashtag, 4);

    let mut bank_card = Vec::new();
    push_u32(&mut bank_card, 0x761e_6af4);
    push_i32(&mut bank_card, 0);
    push_i32(&mut bank_card, 5);

    let media = external_document(&photo_size, &[]);
    let msg = decrypted_message_with_media(&media, &[phone, cashtag, bank_card]);
    let body = wrap_layer_151(&msg);

    assert!(framing::unwrap(&body).is_ok());
}

#[test]
fn unknown_constructor_fails_closed_with_non_secret_diagnostic() {
    let mut bad_media = Vec::new();
    push_u32(&mut bad_media, 0xdead_beef);
    let msg = decrypted_message_with_media(&bad_media, &[]);
    let body = wrap_layer_151(&msg);

    let err = wire::validate_with_diagnostic(&body, "DecryptedMessageLayer")
        .expect_err("unknown constructor must stay fail-closed");
    assert_eq!(err.family, "DecryptedMessageMedia");
    assert_eq!(err.constructor_id, Some(0xdead_beef));
    assert!(matches!(
        framing::unwrap(&body),
        Err(Error::InnerMessageRejected)
    ));
}

#[test]
fn mark_nonresumable_records_protocol_pause_reason() {
    let auth = "a".repeat(64);
    let mut state = State::empty(auth.clone()).unwrap();
    state.mode = StoreMode::Bounded;
    let mut storage = CustodyStorage::new(
        MemoryStorage::default(),
        auth,
        CustodyLimits::new(32, 1024 * 1024, 3600.0).unwrap(),
    )
    .unwrap();
    let mut chat = numera_grammers_secret_chat::chat::Chat::new(
        10,
        20,
        30,
        true,
        numera_grammers_secret_chat::chat::ChatState::Ready,
    );
    chat.adopt_key(numera_grammers_secret_chat::crypto::SharedKey::from_slice(&[7; 256]).unwrap())
        .unwrap();
    chat.dh = Some(numera_grammers_secret_chat::chat::DhRecord {
        g: 2,
        prime: hex::decode(include_str!("fixtures/dh-prime.hex").trim()).unwrap(),
    });
    state.chats.insert(10, chat);
    storage.commit(&state).unwrap();

    storage.mark_nonresumable(10).unwrap();
    let status = storage.status(10).unwrap();
    assert!(status.paused);
    assert!(!status.resumable);
    assert_eq!(status.reason, Some(PauseReason::Protocol));
}

#[test]
fn existing_layer144_primary_types_stay_intact() {
    let doc: enums::DecryptedMessageMedia = types::DecryptedMessageMediaDocument {
        thumb: vec![],
        thumb_w: 0,
        thumb_h: 0,
        mime_type: "application/octet-stream".into(),
        size: 16,
        key: vec![1; 32],
        iv: vec![2; 32],
        attributes: vec![
            types::DocumentAttributeVideo {
                round_message: false,
                duration: 3,
                w: 320,
                h: 240,
            }
            .into(),
            types::DocumentAttributeSticker {
                alt: "🙂".into(),
                stickerset: enums::InputStickerSet::Empty,
            }
            .into(),
        ],
        caption: String::new(),
    }
    .into();
    let bytes = doc.to_bytes();
    assert!(wire::validate(&bytes, "DecryptedMessageMedia").is_ok());
}
