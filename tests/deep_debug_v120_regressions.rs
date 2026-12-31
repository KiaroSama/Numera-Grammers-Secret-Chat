#![allow(clippy::unwrap_used)]
//! Focused regression tests for v1.2.0 deep-debug fixes.

use numera_grammers_secret_chat::{
    Deserializable, Serializable,
    autosave::safe_file_name,
    chat::{Chat, ChatState, Envelope},
    crypto::SharedKey,
    enums, framing,
    ported::{tdexport_json_serialize, tdexport_qt_scale},
    protocol::{ChatRole, SecretChat, typed_state::migrate_json_v1_to_v2},
    types,
};
use serde_json::json;

#[test]
fn dd11_migrate_json_v1_to_v2_handles_format_version_without_flatten_error() {
    let mut chat = SecretChat::new(1, 0, 1, "auth-owner", ChatRole::Initiator);
    chat.adopt_key(&[0x5Au8; 256]).unwrap();
    let snapshot = serde_json::to_value(chat.export_typed_runtime().unwrap()).unwrap();
    let mut flat = snapshot.as_object().unwrap().clone();
    let rekey = flat.remove("rekey").unwrap();
    flat.extend(
        rekey
            .as_object()
            .unwrap()
            .iter()
            .filter(|(k, _)| *k != "phase")
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    flat.remove("gap");
    flat.extend(
        json!({
            "format_version": 1, "gap_requested": false, "gap_end": null,
            "resend_due": null, "resend_request": null, "exchange": null,
            "exchange_role": null, "secret_key": null, "pending_key": null
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    let migrated = migrate_json_v1_to_v2(&serde_json::to_string(&flat).unwrap()).unwrap();
    let v2: serde_json::Value = serde_json::from_str(&migrated).unwrap();
    assert_eq!(v2["format_version"], json!(2));

    let mut unversioned = flat.clone();
    unversioned.remove("format_version");
    let migrated_unv =
        migrate_json_v1_to_v2(&serde_json::to_string(&unversioned).unwrap()).unwrap();
    let v2_unv: serde_json::Value = serde_json::from_str(&migrated_unv).unwrap();
    assert_eq!(v2_unv["format_version"], json!(2));

    flat.insert("format_version".into(), json!(99));
    assert!(migrate_json_v1_to_v2(&serde_json::to_string(&flat).unwrap()).is_err());
}

#[test]
fn dd15_rejects_negative_notify_layer() {
    let mut chat = Chat::for_role(7, 0, 1, false);
    let key = SharedKey::from_slice(&[0x33u8; 256]).unwrap();
    chat.adopt_key(key).unwrap();
    let service = types::DecryptedMessageService {
        random_id: 1,
        action: types::DecryptedMessageActionNotifyLayer { layer: -5 }.into(),
    };
    let body = framing::wrap(service.into(), 46, 0, 0).unwrap().to_bytes();
    let err = numera_grammers_secret_chat::sequence::accept(
        &mut chat,
        Envelope {
            body,
            file: None,
            date: 0,
        },
    );
    assert!(err.is_err());
}

#[test]
fn dd03_rejects_service_frame_with_file() {
    let mut chat = Chat::for_role(8, 0, 1, false);
    let key = SharedKey::from_slice(&[0x44u8; 256]).unwrap();
    chat.adopt_key(key).unwrap();
    let service = types::DecryptedMessageService {
        random_id: 2,
        action: types::DecryptedMessageActionNoop {}.into(),
    };
    let body = framing::wrap(service.into(), 46, 0, 0).unwrap().to_bytes();
    let err = numera_grammers_secret_chat::sequence::accept(
        &mut chat,
        Envelope {
            body,
            file: Some(vec![1, 2, 3]),
            date: 0,
        },
    );
    assert!(err.is_err());
    assert_eq!(chat.state, ChatState::Ready);
}

#[test]
fn dd34_safe_file_name_guards_windows_reserved_variants() {
    for name in ["CONIN$.txt", "CONOUT$", "COM¹.bin", "LPT³", "NUL .log"] {
        let safe = safe_file_name(name);
        assert!(
            safe.starts_with('_'),
            "expected leading underscore for {name}, got {safe}"
        );
    }
}

#[test]
fn dd35_json_serialize_rejects_non_integer_mention_user_id() {
    let res = tdexport_json_serialize::serialize_text(
        vec![],
        vec![12],
        vec!["alice".into()],
        vec!["123},\"evil\":true,{".into()],
        true,
    );
    assert!(res.is_err());
    let ok = tdexport_json_serialize::serialize_text(
        vec![],
        vec![12],
        vec!["alice".into()],
        vec!["42".into()],
        true,
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&ok).unwrap();
    assert_eq!(parsed[0]["user_id"], json!(42));
}

#[test]
fn dd35_qt_scale_rejects_oversized_legacy_buffer() {
    let pixel = vec![vec![vec![128i64]]];
    let res = tdexport_qt_scale::smooth_scale(pixel, 65_536, 65_536);
    assert!(res.is_err());
}

#[test]
fn dd16_debug_on_saved_secret_message_redacts_body() {
    let msg = numera_grammers_secret_chat::autosave::SavedSecretMessage {
        chat_id: 1,
        id: 2,
        sender_id: 3,
        sender_name: "Alice".into(),
        date_unix: 100,
        outgoing: true,
        text: "top-secret-plaintext-marker".into(),
        reply_to_msg_id: None,
        ttl_seconds: None,
        media: None,
    };
    let dbg = format!("{msg:?}");
    assert!(!dbg.contains("top-secret-plaintext-marker"));
    let _ = enums::DecryptedMessageAction::from_bytes;
}
