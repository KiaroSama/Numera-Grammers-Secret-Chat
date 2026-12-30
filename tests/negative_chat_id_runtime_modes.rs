#![allow(deprecated)]
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use numera_grammers_secret_chat::autosave::{AutoSaveStore, SavedSecretMessage};
use numera_grammers_secret_chat::custody::{
    CustodyBackend, CustodyMode, CustodyRecord, CustodyStore, StoreCustodyLimits,
};
use numera_grammers_secret_chat::errors::SecretChatError;
use numera_grammers_secret_chat::ingress::{
    DurableIngressController, EncryptedIngressStore, IngressLimits, IngressOrigin, IngressUpdate,
};
use numera_grammers_secret_chat::manager::{BoxFuture, ManagerLimits, SecretTransport};
use numera_grammers_secret_chat::protocol::{ChatRole, encrypt_frame, wrap_frame};
use numera_grammers_secret_chat::runtime_modes::{
    BoundedSecretChatManager, PersistentSecretChatManager, StrongSecretChatManager,
    TransientSecretChatManager,
};
use numera_grammers_secret_chat::storage_backend::{
    FileStorage, MemoryStorage, PersistedChatRecord, SecretChatStore,
};
use tempfile::tempdir;

const OWNER: &str = "signed-chat-test-authorization";
const STORE_KEY: [u8; 32] = [4; 32];
const CHAT_KEY: [u8; 256] = [7; 256];
const IDS: [i32; 3] = [-698_877_786, -1, i32::MIN];

struct OfflineTransport;

impl SecretTransport for OfflineTransport {
    fn auth_identity(&self) -> &str {
        OWNER
    }

    fn send_encrypted(
        &self,
        _: i64,
        _: i64,
        _: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), SecretChatError>> {
        Box::pin(async { Ok(()) })
    }

    fn send_encrypted_service(
        &self,
        _: i64,
        _: i64,
        _: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), SecretChatError>> {
        Box::pin(async { Ok(()) })
    }

    fn discard_encryption(&self, _: i64, _: bool) -> BoxFuture<'_, Result<(), SecretChatError>> {
        Box::pin(async { Ok(()) })
    }
}

fn record(id: i32) -> PersistedChatRecord {
    PersistedChatRecord::established(id, 101, 202, ChatRole::Acceptor, CHAT_KEY).unwrap()
}

#[test]
fn storage_backend_persists_negative_signed_chat_ids_and_rejects_zero() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("checkpoints");
    let markers = dir.path().join("markers");
    let store = FileStorage::open(&path, STORE_KEY, OWNER).unwrap();
    let marker_store = FileStorage::open(&markers, STORE_KEY, OWNER).unwrap();
    for id in IDS {
        store.save(&record(id)).unwrap();
        marker_store.mark_transient_suspended(id).unwrap();
    }
    let mut invalid = record(-1);
    invalid.chat_id = 0;
    assert!(store.save(&invalid).is_err());
    assert!(marker_store.mark_transient_suspended(0).is_err());
    drop((store, marker_store));

    let store = FileStorage::open(path, STORE_KEY, OWNER).unwrap();
    let marker_store = FileStorage::open(markers, STORE_KEY, OWNER).unwrap();
    for id in IDS {
        assert_eq!(store.get(id).unwrap().unwrap().chat_id, id);
        assert!(marker_store.is_transient_suspended(id).unwrap());
    }
    assert!(store.get(0).unwrap().is_none());
    assert!(!marker_store.is_transient_suspended(0).unwrap());
}

#[tokio::test]
async fn bounded_and_transient_managers_handle_negative_chat_ids() {
    let dir = tempdir().unwrap();
    let checkpoints = dir.path().join("checkpoints");
    let markers = dir.path().join("markers");
    let persistent = PersistentSecretChatManager::open(
        OfflineTransport,
        FileStorage::open(&checkpoints, STORE_KEY, OWNER).unwrap(),
        ManagerLimits::default(),
    )
    .await
    .unwrap();
    let bounded = BoundedSecretChatManager::new(
        persistent,
        CustodyStore::open_durable(dir.path().join("custody"), STORE_KEY).unwrap(),
        StoreCustodyLimits::default(),
        Duration::from_secs(60),
    );
    let transient = TransientSecretChatManager::open_after_restart(
        OfflineTransport,
        FileStorage::open(&markers, STORE_KEY, OWNER).unwrap(),
        ManagerLimits::default(),
    )
    .await
    .unwrap();
    for id in IDS {
        bounded.register_and_persist(record(id)).await.unwrap();
        assert_eq!(
            bounded.custody_status(id).await.unwrap().chat_id(),
            i64::from(id)
        );
        bounded.send_text(id, "bounded message").await.unwrap();
        transient.register_chat(record(id)).await.unwrap();
        transient.send_text(id, "transient message").await.unwrap();
    }
    let mut invalid = record(-1);
    invalid.chat_id = 0;
    assert!(bounded.register_and_persist(invalid.clone()).await.is_err());
    assert!(transient.register_chat(invalid).await.is_err());
    drop((bounded, transient));

    let persistent = PersistentSecretChatManager::open(
        OfflineTransport,
        FileStorage::open(checkpoints, STORE_KEY, OWNER).unwrap(),
        ManagerLimits::default(),
    )
    .await
    .unwrap();
    let transient = TransientSecretChatManager::open_after_restart(
        OfflineTransport,
        FileStorage::open(markers, STORE_KEY, OWNER).unwrap(),
        ManagerLimits::default(),
    )
    .await
    .unwrap();
    for id in IDS {
        assert_eq!(persistent.snapshot_chat(id).await.unwrap().chat_id, id);
        assert_eq!(
            transient.register_chat(record(id)).await.unwrap_err(),
            SecretChatError::Protocol("transient chat permanently suspended after restart"),
        );
    }
    assert_eq!(
        persistent.snapshot_chat(0).await.unwrap_err(),
        SecretChatError::UnknownChat { chat_id: 0 }
    );
}

#[tokio::test]
async fn strong_manager_ingests_and_applies_negative_chat_id_stream() {
    let dir = tempdir().unwrap();
    let persistent = PersistentSecretChatManager::open(
        OfflineTransport,
        MemoryStorage::new(OWNER).unwrap(),
        ManagerLimits::default(),
    )
    .await
    .unwrap();
    let ingress = DurableIngressController::new(
        OWNER,
        EncryptedIngressStore::open(dir.path().join("ingress"), STORE_KEY).unwrap(),
        IngressLimits::default(),
    );
    let strong = StrongSecretChatManager::new(persistent, ingress).unwrap();
    for id in IDS {
        strong.register_and_persist(record(id)).await.unwrap();
    }
    let body = wrap_frame(
        &serde_json::json!({"random_id": 13, "message": "signed chat"}),
        46,
        0,
        1,
    )
    .unwrap();
    let payload = encrypt_frame(&CHAT_KEY, &body, 0).unwrap();
    let update = |id: i32| IngressUpdate {
        stream_id: format!("secret-chat/{id}"),
        order: 1,
        provenance: IngressOrigin::VerifiedTransport,
        associated_chat_id: Some(i64::from(id)),
        payload: payload.clone(),
    };
    assert!(matches!(
        strong.ingest_before_ack(update(0)).await,
        Err(SecretChatError::IngressRefused { .. })
    ));
    for id in IDS {
        let captured = strong.ingest_before_ack(update(id)).await.unwrap();
        assert_eq!(captured.stream_id, format!("secret-chat/{id}"));
    }
    let applied = strong.apply_delivery(IDS[0], 1).await.unwrap();
    assert_eq!(applied[0].text.as_deref(), Some("signed chat"));
    assert!(strong.acknowledge_delivery(IDS[0], 1).await.unwrap());
    let replayed = strong.replay_pending().await.unwrap();
    assert_eq!(replayed.applied.len(), 2);
    for id in [IDS[1], IDS[2]] {
        let (_, order, messages) = replayed
            .applied
            .iter()
            .find(|(chat, _, _)| *chat == id)
            .unwrap();
        assert_eq!(*order, 1);
        assert_eq!(messages[0].text.as_deref(), Some("signed chat"));
        assert!(strong.acknowledge_delivery(id, 1).await.unwrap());
    }
}

#[test]
fn custody_and_autosave_stores_persist_negative_chat_ids() {
    let dir = tempdir().unwrap();
    let custody_path = dir.path().join("custody");
    let autosave_path = dir.path().join("autosave");
    let mut custody = CustodyStore::open_durable(&custody_path, STORE_KEY).unwrap();
    let mut autosave = AutoSaveStore::open(autosave_path.clone(), STORE_KEY).unwrap();
    for id in IDS {
        let mut record = CustodyRecord::new(
            i64::from(id),
            OWNER,
            CustodyMode::Bounded,
            CustodyBackend::EncryptedFile,
            StoreCustodyLimits::default(),
        );
        record.push_payload(b"retained frame").unwrap();
        custody.save_record(&record).unwrap();
        autosave.start_auto_save(id).unwrap();
        let message = SavedSecretMessage {
            id: 13,
            chat_id: id,
            sender_id: 202,
            sender_name: "Peer".into(),
            outgoing: false,
            date_unix: 1_700_000_000,
            text: "saved text".into(),
            reply_to_msg_id: None,
            ttl_seconds: None,
            media: None,
        };
        assert!(autosave.record_message(message).unwrap());
    }
    drop((custody, autosave));

    let custody = CustodyStore::open_durable(custody_path, STORE_KEY).unwrap();
    let autosave = AutoSaveStore::open(autosave_path, STORE_KEY).unwrap();
    for id in IDS {
        let record = custody.load_record(i64::from(id), OWNER).unwrap();
        assert_eq!(record.retained_count(), 1);
        let saved = autosave.read_saved_messages(id, 1);
        assert_eq!(saved[0].chat_id, id);
        assert_eq!(saved[0].text, "saved text");
    }
}
