#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;
#[path = "support_manager/transient.rs"]
mod transient;
use numera_grammers_secret_chat::{
    custody::{ProtectedFileStorage, TransientLimits, TransientStorage},
    manager::{Options, SecretChatManager},
    storage::Storage,
};
use std::{sync::Arc, time::Duration};
use support::*;
use transient::*;
async fn soon<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .unwrap()
}
#[tokio::test]
async fn changed_authorization_refuses_without_recovery_effects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("protected.json");
    let (a, b, w, id) = pair(
        ProtectedFileStorage::open(&path).unwrap(),
        TransientLimits::default(),
    )
    .await;
    a.stop().await.unwrap();
    let before = std::fs::read(&path).unwrap();
    let count = w.lock().unwrap().sent.len();
    w.lock().unwrap().authorization = Some("22".repeat(32));
    let restored = SecretChatManager::new(
        Fake {
            user: 1000,
            world: Arc::clone(&w),
        },
        TransientStorage::new(
            ProtectedFileStorage::open(&path).unwrap(),
            "11".repeat(32),
            TransientLimits::default(),
        )
        .unwrap(),
        "11".repeat(32),
        Options::default(),
    )
    .unwrap();
    assert!(restored.start().await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(w.lock().unwrap().sent.len(), count);
    assert!(restored.status(id).unwrap().key_fingerprint.is_some());
    restored.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn real_grammers_authorization_surface_uses_caller_session_without_connection() {
    use grammers_session::{Session, SessionData, storages::MemorySession};
    let mut data = SessionData {
        home_dc: 2,
        ..Default::default()
    };
    let key = std::array::from_fn(|i| i as u8);
    data.dc_options.get_mut(&2).unwrap().auth_key = Some(key);
    let session = Arc::new(MemorySession::from(data));
    let pool = grammers_mtsender::SenderPool::new(Arc::clone(&session), 12345);
    let _client = grammers_client::Client::new(pool.handle.clone());
    assert_eq!(session.home_dc_id().unwrap(), 2);
    assert_eq!(pool.handle.session.home_dc_id().unwrap(), 2);
    assert_eq!(
        pool.handle.session.dc_option(2).unwrap().unwrap().auth_key,
        Some(key)
    );
    assert!(Arc::strong_count(&session) >= 2); /* The original caller's runner is never spawned and no invocation occurs. */
}
#[tokio::test]
async fn gap_completion_and_duplicate_preserve_original_delivery_ids() {
    use numera_grammers_secret_chat::manager::Event;
    let store = TestStorage::default();
    let (a, b, w, id) = pair(store.clone(), TransientLimits::default()).await;
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&received);
    a.on_async("MessageReceived", "collect", move |event| {
        let seen = Arc::clone(&seen);
        async move {
            if let Event::MessageReceived(m) = event {
                seen.lock().unwrap().push((m.random_id, m.text.clone()));
            }
            Ok(())
        }
    })
    .unwrap();
    let first_id = b.send_message(id, "first", None, None).await.unwrap();
    let second_id = b.send_message(id, "second", None, None).await.unwrap();
    let (first, second) = {
        let mut world = w.lock().unwrap();
        let updates = world.updates.get_mut(&1000).unwrap();
        (updates.pop_front().unwrap(), updates.pop_front().unwrap())
    };
    a.handle_update(&second).await;
    a.settle().await.unwrap();
    assert!(received.lock().unwrap().is_empty());
    a.handle_update(&first).await;
    a.settle().await.unwrap();
    assert_eq!(
        *received.lock().unwrap(),
        [(first_id, "first".into()), (second_id, "second".into())]
    );
    let counter = store.load().unwrap().unwrap().chats[&id].in_seq_no;
    a.handle_update(&second).await;
    a.settle().await.unwrap();
    assert_eq!(received.lock().unwrap().len(), 2);
    assert_eq!(store.load().unwrap().unwrap().chats[&id].in_seq_no, counter);
    assert!(!a.is_suspended(id).unwrap());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn gap_payload_stays_volatile_until_retention_expiry_suspends() {
    let store = TestStorage::default();
    let limits = TransientLimits {
        retention_seconds: 0.5,
        ..Default::default()
    };
    let (a, b, w, id) = pair(store.clone(), limits).await;
    b.send_message(id, "first synthetic gap", None, None)
        .await
        .unwrap();
    b.send_message(id, "second synthetic gap", None, None)
        .await
        .unwrap();
    let second = {
        let mut world = w.lock().unwrap();
        let updates = world.updates.get_mut(&1000).unwrap();
        let _ = updates.pop_front().unwrap();
        updates.pop_front().unwrap()
    };
    a.handle_update(&second).await;
    let before = store.load().unwrap().unwrap().chats[&id].clone();
    assert!(before.gaps.is_empty());
    assert_eq!((before.gap_end, before.resend_due), (None, None));
    assert!(
        !serde_json::to_string(&store.load().unwrap())
            .unwrap()
            .contains("second synthetic gap")
    );
    soon(async {
        while !a.is_suspended(id).unwrap() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(
        a.is_suspended(id).unwrap(),
        "the owned expiry timer acts without another public operation"
    );
    assert!(
        a.send_message(id, "refuse after expiry", None, None)
            .await
            .is_err()
    );
    assert!(a.is_suspended(id).unwrap());
    let after = store.load().unwrap().unwrap().chats[&id].clone();
    assert_eq!(before.in_seq_no, after.in_seq_no);
    assert_eq!((after.gap_end, after.resend_due), (None, None));
    assert_eq!(
        before.key.as_ref().unwrap().fingerprint(),
        after.key.as_ref().unwrap().fingerprint()
    );
    assert!(w.lock().unwrap().discards.is_empty());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn deadline_drops_transport_future_without_a_stale_owned_rpc() {
    let store = TestStorage::default();
    let limits = TransientLimits {
        operation_seconds: 0.04,
        ..Default::default()
    };
    let (a, b, w, id) = pair(store.clone(), limits).await;
    let gate = Arc::new(Gate::default());
    w.lock().unwrap().send_gate = Some(Arc::clone(&gate));
    assert!(
        a.send_message(id, "uncertain synthetic send", None, None)
            .await
            .is_err()
    );
    assert_eq!(w.lock().unwrap().active_sends, 0);
    assert!(a.is_suspended(id).unwrap());
    assert_eq!(a.active_handler_tasks(), 0);
    gate.release.notify_one();
    tokio::task::yield_now().await;
    assert!(store.load().unwrap().unwrap().chats[&id].key.is_some());
    assert!(store.load().unwrap().unwrap().chats[&id].outbox.is_empty());
    assert!(w.lock().unwrap().discards.is_empty());
    assert!(b.read_history(id, 1).unwrap().is_empty());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
