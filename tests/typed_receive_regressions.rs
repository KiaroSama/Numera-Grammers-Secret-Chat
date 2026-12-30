#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use numera_grammers_secret_chat::{
    Identifiable, Serializable, enums, framing,
    ported::schema_secret_tl,
    protocol::{ChatRole, SecretChat, encrypt_frame, wrap_frame},
    types,
};
use serde_json::json;

const KEY: [u8; 256] = [7; 256];

fn chat() -> SecretChat {
    let mut chat = SecretChat::new(7, 1, 2, "typed-receive-test", ChatRole::Acceptor);
    chat.adopt_key(&KEY).unwrap();
    chat
}

fn body(sequence: i64) -> Vec<u8> {
    wrap_frame(
        &json!({"random_id": sequence + 1, "message": sequence.to_string()}),
        73,
        0,
        2 * sequence + 1,
    )
    .unwrap()
}

#[test]
fn typed_receive_restores_v061_pending_json_and_drains_the_gap() {
    let mut receiver = chat();
    let template = receiver.export_typed_runtime().unwrap();
    let mut persisted = serde_json::to_value(template).unwrap();
    // v0.6.1 stored pending rows as {seq_no, body: hex, file: null}.
    persisted["pending_frames"] = json!([{"seq_no":1,"body":hex::encode(body(1)),"file":null}]);
    persisted["pending_frame_keys"] =
        json!({"1":numera_grammers_secret_chat::protocol::key_fingerprint(&KEY).unwrap()});
    persisted["gap"] =
        json!({"kind":"Active", "gap_end":1, "resend_due":[1,1], "resend_request":[1,1]});
    persisted["negotiated_layer"] = json!(73);
    receiver
        .import_typed_runtime(&serde_json::from_value(persisted).unwrap())
        .unwrap();
    let ready = receiver
        .receive_encrypted_frames(&encrypt_frame(&KEY, &body(0), 0).unwrap())
        .unwrap();
    assert_eq!(
        ready.iter().map(|m| m.text.as_deref()).collect::<Vec<_>>(),
        [Some("0"), Some("1")]
    );
    assert!(!receiver.gap_requested());
}

#[test]
fn typed_service_actions_preserve_serialized_json() {
    for action in [
        json!({"id":0xa1733aec_u32,"fields":{"ttl_seconds":12}}),
        json!({"id":0x0c4f40be_u32,"fields":{"random_ids":[7,-8]}}),
        json!({"id":0x65614304_u32,"fields":{"random_ids":[7]}}),
        json!({"id":0x8ac1f475_u32,"fields":{"random_ids":[7]}}),
        json!({"id":0x6719e45c_u32,"fields":{}}),
        json!({"id":0x511110b0_u32,"fields":{"start_seq_no":0,"end_seq_no":2}}),
        json!({"id":0xf3048883_u32,"fields":{"layer":144}}),
        json!({"id":0xccb27641_u32,"fields":{"action":{"id":0x16bf744e_u32,"fields":{}}}}),
        json!({"id":0xf3c9611b_u32,"fields":{"exchange_id":-9,"g_a":{"hex":"0102"}}}),
        json!({"id":0x6fe1735b_u32,"fields":{"exchange_id":-9,"g_b":{"hex":"0203"},"key_fingerprint":-10}}),
        json!({"id":0xdd05ec6b_u32,"fields":{"exchange_id":-9}}),
        json!({"id":0xec2e0b9b_u32,"fields":{"exchange_id":-9,"key_fingerprint":-10}}),
        json!({"id":0xa82fdd63_u32,"fields":{}}),
    ] {
        let encoded = schema_secret_tl::encode_object(json!({
            "id":types::DecryptedMessageService::CONSTRUCTOR_ID,
            "fields":{"random_id":19,"action":action}
        }))
        .unwrap();
        let old =
            schema_secret_tl::decode_object(encoded.clone(), "DecryptedMessage".into(), 0).unwrap();
        let expected = &old["object"]["fields"]["action"];
        let message =
            <enums::DecryptedMessage as numera_grammers_secret_chat::Deserializable>::from_bytes(
                &hex::decode(encoded).unwrap(),
            )
            .unwrap();
        let wrapped = framing::wrap(message, 73, 0, 1).unwrap().to_bytes();
        let mut receiver = chat();
        let frame = encrypt_frame(&KEY, &wrapped, 0).unwrap();
        let message = receiver.receive_encrypted_frame(&frame).unwrap();
        let actual = if expected["id"] == 0x511110b0_u32 {
            assert_eq!(message.action.as_ref().unwrap()["id"], 0xa82fdd63_u32);
            receiver.take_immediate_actions().remove(0)
        } else {
            message.action.clone().unwrap()
        };
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            serde_json::to_vec(expected).unwrap()
        );
    }
}
