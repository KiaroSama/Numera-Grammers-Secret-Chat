#![allow(clippy::unwrap_used)]
use super::{
    EncryptedIngressStorage,
    coordinator::DurableIngress,
    ledger::{Ledger, RECORD},
};
use crate::{
    binding::AuthorizationBinding,
    custody::IngressLimits,
    error::Error,
    storage::{SecretRecord, State, Storage, StoreMode},
};
use grammers_mtsender::IngressReceiptKind;
use grammers_session::updates::{MessageBoxes, durable};
use grammers_tl_types::{self as tl, Serializable};
use sha2::{Digest, Sha256};

fn sample_checkpoint() -> Vec<u8> {
    MessageBoxes::new().durable_checkpoint().unwrap()
}

fn limits() -> IngressLimits {
    IngressLimits::new(32, 1024 * 1024, 3600.0).unwrap()
}

fn binding() -> AuthorizationBinding {
    AuthorizationBinding::v2(1, 2, [0x42; 32], "compact").unwrap()
}

fn encrypted_update(chat_id: i32, qts: i32) -> (tl::enums::Update, [u8; 32]) {
    let update = tl::enums::Update::NewEncryptedMessage(tl::types::UpdateNewEncryptedMessage {
        message: tl::enums::EncryptedMessage::Message(tl::types::EncryptedMessage {
            random_id: i64::from(chat_id) * 10 + i64::from(qts),
            chat_id,
            date: 100,
            bytes: vec![0xAA; 64],
            file: tl::enums::EncryptedFile::Empty,
        }),
        qts,
    });
    let hash = <[u8; 32]>::from(Sha256::digest(update.to_bytes()));
    (update, hash)
}

#[test]
fn ledger_reads_v1_hex_and_persists_compact_v2_base64() {
    let dir = tempfile::tempdir().unwrap();
    let lim = limits();
    let ckpt = sample_checkpoint();
    let (u1, _) = encrypted_update(10, 1);
    let out = durable::encode_output(&(
        vec![(
            u1,
            grammers_session::updates::State {
                date: 0,
                seq: 0,
                message_box: None,
            },
        )],
        vec![],
        vec![],
    ))
    .unwrap();
    let raw_env = vec![0x11; 256];
    let ident = hex::encode(Sha256::digest(b"id1"));
    let now_ms = super::ledger::now().unwrap();

    // Construct a legacy v1 hex ledger JSON payload.
    let v1_json = serde_json::json!({
        "version": 1,
        "checkpoint": SecretRecord::new(ckpt.clone()),
        "receipt_frontier": 0,
        "next_id": 2,
        "batches": [{
            "id": 1,
            "identity": ident,
            "kind": "live",
            "envelope": SecretRecord::new(raw_env),
            "request": SecretRecord::new(vec![]),
            "before": SecretRecord::new(ckpt.clone()),
            "after": SecretRecord::new(ckpt.clone()),
            "output": SecretRecord::new(out),
            "cursor": 0,
            "applied": [],
            "created_ms": now_ms,
        }],
        "inputs": [],
        "paused": false,
    });
    let v1_bytes = serde_json::to_vec(&v1_json).unwrap();
    let mut state = State::empty(binding().fingerprint()).unwrap();
    state.mode = StoreMode::Ingress;
    state
        .private_records
        .insert(RECORD.into(), SecretRecord::new(v1_bytes.clone()));

    let loaded = Ledger::load(&state, &lim).unwrap();
    let v2_bytes = loaded.encode_validated(&lim).unwrap();
    assert!(
        v2_bytes.len() < v1_bytes.len(),
        "v2 base64 ({}) should be smaller than v1 hex ({})",
        v2_bytes.len(),
        v1_bytes.len()
    );
    let roundtrip: serde_json::Value = serde_json::from_slice(&v2_bytes).unwrap();
    assert_eq!(roundtrip["version"], 2);
    assert!(
        roundtrip["checkpoint"]
            .as_str()
            .is_some_and(|s| s.starts_with("b64:"))
    );

    // Open through EncryptedIngressStorage + DurableIngress and inspect diagnostics.
    let mut store = EncryptedIngressStorage::open(
        dir.path().join("ing.json"),
        [7; 32],
        binding(),
        4 * 1024 * 1024,
    )
    .unwrap();
    state
        .private_records
        .insert(RECORD.into(), SecretRecord::new(v2_bytes.to_vec()));
    store.commit(&state).unwrap();
    let ingress = DurableIngress::new(store, lim).unwrap();
    let diag = ingress.ledger_diagnostics().unwrap();
    assert_eq!(diag.batch_count, 1);
    assert_eq!(diag.deferred_rows_by_chat.get(&10), Some(&1));
}

#[test]
fn compact_applied_batches_strips_applied_and_keeps_deferred() {
    let dir = tempfile::tempdir().unwrap();
    let lim = limits();
    let ckpt = sample_checkpoint();
    let (u1, h1) = encrypted_update(10, 1);
    let (u2, _) = encrypted_update(20, 2);
    let empty_state = grammers_session::updates::State {
        date: 0,
        seq: 0,
        message_box: None,
    };
    let out = (
        vec![(u1, empty_state.clone()), (u2, empty_state)],
        vec![],
        vec![],
    );
    let mut ledger = Ledger::default();
    ledger.bootstrap(ckpt.clone()).unwrap();
    let super::ledger::CaptureOutcome::Batch(bid) = ledger
        .capture(
            (&ckpt, &ckpt),
            IngressReceiptKind::Live,
            &vec![0x99; 512],
            &[],
            &out,
            &lim,
        )
        .unwrap()
    else {
        panic!("expected batch");
    };
    ledger.mark(bid, 0, &h1).unwrap();

    let mut store = EncryptedIngressStorage::open(
        dir.path().join("cmp.json"),
        [9; 32],
        binding(),
        4 * 1024 * 1024,
    )
    .unwrap();
    let mut state = State::empty(binding().fingerprint()).unwrap();
    state.mode = StoreMode::Ingress;
    let encoded = ledger.encode_validated(&lim).unwrap();
    state
        .private_records
        .insert(RECORD.into(), SecretRecord::new(encoded.to_vec()));
    store.commit(&state).unwrap();
    let ingress = DurableIngress::new(store, lim).unwrap();
    let before = ingress.ledger_diagnostics().unwrap().total_bytes;
    assert_eq!(ingress.compact_applied_batches().unwrap(), 1);
    let after_diag = ingress.ledger_diagnostics().unwrap();
    assert!(after_diag.total_bytes < before);
    assert_eq!(after_diag.deferred_rows_by_chat.get(&10), None);
    assert_eq!(after_diag.deferred_rows_by_chat.get(&20), Some(&1));

    // Second compaction is a no-op.
    assert_eq!(ingress.compact_applied_batches().unwrap(), 0);
    // Active/unknown chat refusal on retire_paused_chat_ingress_atomic.
    assert!(matches!(
        ingress.retire_paused_chat_ingress_atomic(20),
        Err(Error::UnknownChat { chat_id: 20 })
    ));
}
