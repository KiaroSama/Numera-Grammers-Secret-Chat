#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;
#[path = "support_manager/transient.rs"]
mod transient;
use numera_grammers_secret_chat::{
    chat::ChatState,
    custody::{ProtectedFileStorage, TransientLimits, TransientStorage},
    error::Result,
    manager::{Options, SecretChatManager},
    storage::Storage,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use support::*;
use transient::*;
async fn soon<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .unwrap()
}
#[tokio::test]
async fn disabling_requests_preserves_existing_conversation() {
    let (a, b, w, id) = pair(TestStorage::default(), TransientLimits::default()).await;
    let incoming = b.create(peer(1000)).await.unwrap().id;
    pump(&a, &b, &w).await;
    a.accept(incoming).await.unwrap();
    pump(&a, &b, &w).await;
    assert_eq!(a.status(incoming).unwrap().state, ChatState::Ready);
    a.set_accepting_requests(false).unwrap();
    let before = w.lock().unwrap().request_ids.len();
    assert!(a.create(peer(2000)).await.is_err());
    assert_eq!(w.lock().unwrap().request_ids.len(), before);
    let refused = b.create(peer(1000)).await.unwrap().id;
    pump(&a, &b, &w).await;
    assert!(a.status(refused).is_err());
    a.send_message(id, "still live", None, None).await.unwrap();
    assert!(!a.is_suspended(id).unwrap());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn protected_shutdown_cancels_callback_and_preserves_keys() {
    let store = TestStorage::default();
    let (a, b, w, id) = pair(store.clone(), TransientLimits::default()).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&entered);
    let cleaned = Arc::new(AtomicBool::new(false));
    let done = Arc::clone(&cleaned);
    a.on_async_with_cleanup(
        "MessageReceived",
        "waiting",
        move |_| {
            let signal = Arc::clone(&signal);
            async move {
                signal.notify_one();
                std::future::pending::<Result<()>>().await
            }
        },
        move |_| {
            let done = Arc::clone(&done);
            async move {
                done.store(true, Ordering::Release);
                Ok(())
            }
        },
    )
    .unwrap();
    b.send_message(id, "waiting", None, None).await.unwrap();
    pump(&a, &b, &w).await;
    soon(entered.notified()).await;
    a.stop().await.unwrap();
    assert!(cleaned.load(Ordering::Acquire));
    assert_eq!(a.active_handler_tasks(), 0);
    assert!(a.is_suspended(id).unwrap());
    assert!(store.load().unwrap().unwrap().chats[&id].key.is_some());
    b.stop().await.unwrap();
}
#[tokio::test]
async fn cancelled_protected_callback_can_stop_without_join_cycle() {
    let (a, b, w, id) = pair(TestStorage::default(), TransientLimits::default()).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&entered);
    let done = Arc::new(AtomicBool::new(false));
    let completed = Arc::clone(&done);
    let manager = a.clone();
    a.on_async_with_cleanup(
        "MessageReceived",
        "waiting",
        move |_| {
            let signal = Arc::clone(&signal);
            async move {
                signal.notify_one();
                std::future::pending::<Result<()>>().await
            }
        },
        move |_| {
            let manager = manager.clone();
            let completed = Arc::clone(&completed);
            async move {
                manager.stop().await?;
                completed.store(true, Ordering::Release);
                Ok(())
            }
        },
    )
    .unwrap();
    b.send_message(id, "cleanup", None, None).await.unwrap();
    pump(&a, &b, &w).await;
    soon(entered.notified()).await;
    soon(a.stop()).await.unwrap();
    assert!(done.load(Ordering::Acquire));
    assert_eq!(a.active_handler_tasks(), 0);
    b.stop().await.unwrap();
}
#[tokio::test]
async fn failed_suspension_commit_still_cancels_owned_callback() {
    let store = TestStorage::default();
    let (a, b, w, id) = pair(store.clone(), TransientLimits::default()).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&entered);
    let done = Arc::new(AtomicBool::new(false));
    let completed = Arc::clone(&done);
    a.on_async_with_cleanup(
        "MessageReceived",
        "waiting",
        move |_| {
            let signal = Arc::clone(&signal);
            async move {
                signal.notify_one();
                std::future::pending::<Result<()>>().await
            }
        },
        move |_| {
            let completed = Arc::clone(&completed);
            async move {
                completed.store(true, Ordering::Release);
                Ok(())
            }
        },
    )
    .unwrap();
    b.send_message(id, "active", None, None).await.unwrap();
    pump(&a, &b, &w).await;
    soon(entered.notified()).await;
    store.failures.store(1, Ordering::Release);
    assert!(a.close(id).await.is_err());
    a.settle().await.unwrap();
    assert!(done.load(Ordering::Acquire));
    assert!(a.is_suspended(id).unwrap());
    assert_eq!(a.active_handler_tasks(), 0);
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn reconstructed_protected_manager_refuses_without_erasing_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("protected.json");
    let (a, b, w, id) = pair(
        ProtectedFileStorage::open(&path).unwrap(),
        TransientLimits::default(),
    )
    .await;
    a.send_message(id, "crash window", None, None)
        .await
        .unwrap();
    let before = ProtectedFileStorage::open(&path).err();
    assert!(before.is_some());
    let key = a.status(id).unwrap().key_fingerprint;
    a.stop().await.unwrap();
    let persisted = ProtectedFileStorage::open(&path).unwrap();
    let before = persisted.load().unwrap().unwrap().chats[&id].clone();
    drop(persisted);
    let count = w.lock().unwrap().sent.len();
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
    restored.start().await.unwrap();
    assert!(restored.is_suspended(id).unwrap());
    assert!(
        restored
            .send_message(id, "refuse", None, None)
            .await
            .is_err()
    );
    assert_eq!(w.lock().unwrap().sent.len(), count);
    assert_eq!(restored.status(id).unwrap().key_fingerprint, key);
    assert_eq!(restored.status(id).unwrap().state, ChatState::Suspended);
    restored.stop().await.unwrap();
    let after = ProtectedFileStorage::open(&path)
        .unwrap()
        .load()
        .unwrap()
        .unwrap()
        .chats[&id]
        .clone();
    assert_eq!(before.out_seq_no, after.out_seq_no);
    assert_eq!(before.in_seq_no, after.in_seq_no);
    assert_eq!(
        before.key.as_ref().unwrap().fingerprint(),
        after.key.as_ref().unwrap().fingerprint()
    );
    assert!(w.lock().unwrap().discards.is_empty());
    b.stop().await.unwrap();
}
#[tokio::test]
async fn malformed_frame_suspends_without_erasing_key_or_advancing_counter() {
    let store = TestStorage::default();
    let (a, b, w, id) = pair(store.clone(), TransientLimits::default()).await;
    let before = store.load().unwrap().unwrap().chats[&id].clone();
    assert!(
        a.receive(id, b"bad synthetic frame", None, 123)
            .await
            .is_err()
    );
    assert!(a.is_suspended(id).unwrap());
    let after = store.load().unwrap().unwrap().chats[&id].clone();
    assert_eq!(
        before.key.as_ref().unwrap().fingerprint(),
        after.key.as_ref().unwrap().fingerprint()
    );
    assert_eq!(before.in_seq_no, after.in_seq_no);
    assert!(w.lock().unwrap().discards.is_empty());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[test]
fn protected_close_clears_gap_end_resend_due_and_sets_closed_reason() {
    use numera_grammers_secret_chat::{
        Serializable,
        chat::{Chat, Envelope},
        crypto::SharedKey,
        error::CloseReason,
        framing,
        protocol::Protocol,
        storage::{State, StoreMode},
        types::DecryptedMessageService,
    };

    let auth = "11".repeat(32);
    let mut store = TestStorage::default();
    let mut state = State::empty(auth.clone()).unwrap();
    state.mode = StoreMode::Protected;
    let id = 7;
    let mut chat = Chat::new(id, 101, 202, true, ChatState::Ready);
    let key = SharedKey::from_slice(&[7; 256]).unwrap();
    let previous = SharedKey::from_slice(&[8; 256]).unwrap();
    let fingerprints = (key.fingerprint(), previous.fingerprint());
    chat.adopt_key(key).unwrap();
    chat.previous_key = Some(previous);
    chat.in_seq_no = 1;
    chat.out_seq_no = 2;
    let body = framing::wrap(
        DecryptedMessageService {
            random_id: 13,
            action: numera_grammers_secret_chat::enums::DecryptedMessageAction::Noop,
        }
        .into(),
        46,
        1,
        4,
    )
    .unwrap()
    .to_bytes();
    chat.gaps.insert(
        2,
        Envelope {
            body,
            file: None,
            date: 0,
        },
    );
    chat.gap_key_fingerprints.insert(2, fingerprints.0);
    chat.gap_end = Some(2);
    chat.resend_due = Some((2, 2));
    state.chats.insert(id, chat);
    store.commit(&state).unwrap();

    let mut stopped = TestStorage::default();
    stopped.commit(&state).unwrap();
    let mut protocol = Protocol::open(stopped.clone(), auth.clone()).unwrap();
    protocol.start().unwrap();
    protocol.stop().unwrap();
    let stored = stopped.load().unwrap().unwrap();
    let suspended = &stored.chats[&id];
    assert_eq!((suspended.gap_end, suspended.resend_due), (None, None));

    let mut protocol = Protocol::open(store.clone(), auth).unwrap();
    protocol.start().unwrap();
    protocol
        .close_with_reason(id, CloseReason::Protocol)
        .unwrap();
    protocol.close(id).unwrap();
    let state = store.load().unwrap().unwrap();
    state.validate().unwrap();
    let chat = &state.chats[&id];
    assert_eq!(chat.state, ChatState::Suspended);
    assert!(chat.paused);
    assert_eq!(chat.closed_reason, Some(CloseReason::Protocol));
    assert!(chat.gaps.is_empty() && chat.gap_key_fingerprints.is_empty());
    assert_eq!((chat.gap_end, chat.resend_due), (None, None));
    assert_eq!((chat.in_seq_no, chat.out_seq_no), (1, 2));
    assert_eq!(
        (
            chat.key.as_ref().unwrap().fingerprint(),
            chat.previous_key.as_ref().unwrap().fingerprint(),
        ),
        fingerprints
    );
}

#[tokio::test]
async fn protected_live_rekey_keeps_counters_and_remains_serviceable() {
    let store = TestStorage::default();
    let (a, b, w, id) = pair(store.clone(), TransientLimits::default()).await;
    let before = store.load().unwrap().unwrap().chats[&id].clone();
    a.rekey(id).await.unwrap();
    pump(&a, &b, &w).await;
    let after = store.load().unwrap().unwrap().chats[&id].clone();
    assert_ne!(
        before.key.as_ref().unwrap().fingerprint(),
        after.key.as_ref().unwrap().fingerprint()
    );
    assert!(after.out_seq_no > before.out_seq_no);
    assert!(after.in_seq_no >= before.in_seq_no);
    assert!(after.exchange.is_none());
    assert!(after.outbox.is_empty());
    assert!(!a.is_suspended(id).unwrap());
    assert_eq!(
        a.status(id).unwrap().key_fingerprint,
        b.status(id).unwrap().key_fingerprint
    );
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn protected_simultaneous_rekeys_converge_without_suspension() {
    let (a, b, w, id) = pair(TestStorage::default(), TransientLimits::default()).await;
    a.rekey(id).await.unwrap();
    b.rekey(id).await.unwrap();
    pump(&a, &b, &w).await;
    assert_eq!(
        a.status(id).unwrap().key_fingerprint,
        b.status(id).unwrap().key_fingerprint
    );
    assert!(!a.status(id).unwrap().exchange_in_progress);
    assert!(!b.status(id).unwrap().exchange_in_progress);
    assert!(!a.is_suspended(id).unwrap());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn earlier_suspending_handler_prevents_later_delivery() {
    use numera_grammers_secret_chat::manager::Event;
    let (a, b, w, id) = pair(TestStorage::default(), TransientLimits::default()).await;
    let first = a.clone();
    a.on_async("MessageReceived", "suspend", move |event| {
        let first = first.clone();
        async move { first.close(event.chat_id()).await }
    })
    .unwrap();
    let deliveries = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&deliveries);
    a.on_async("MessageReceived", "later", move |_| {
        let seen = Arc::clone(&seen);
        async move {
            seen.store(true, Ordering::Release);
            Ok(())
        }
    })
    .unwrap();
    let diagnostics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::clone(&diagnostics);
    a.on_async("DecryptFailed", "diagnostic", move |event| {
        let seen = Arc::clone(&seen);
        async move {
            if matches!(event, Event::DecryptFailed { .. }) {
                seen.fetch_add(1, Ordering::AcqRel);
            }
            Ok(())
        }
    })
    .unwrap();
    b.send_message(id, "stop before later", None, None)
        .await
        .unwrap();
    pump(&a, &b, &w).await;
    a.settle().await.unwrap();
    a.settle().await.unwrap();
    assert!(!deliveries.load(Ordering::Acquire));
    assert_eq!(diagnostics.load(Ordering::Acquire), 1);
    assert!(a.is_suspended(id).unwrap());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn protected_delivery_requires_explicit_read_receipt() {
    use numera_grammers_secret_chat::{
        enums::{DecryptedMessage, DecryptedMessageAction},
        manager::Event,
    };
    let (a, b, w, id) = pair(TestStorage::default(), TransientLimits::default()).await;
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&got);
    a.on_async("MessageReceived", "collect", move |event| {
        let seen = Arc::clone(&seen);
        async move {
            if let Event::MessageReceived(message) = event {
                seen.lock().unwrap().push(message);
            }
            Ok(())
        }
    })
    .unwrap();
    b.set_ttl(id, 30).await.unwrap();
    b.send_message(id, "timed", None, None).await.unwrap();
    pump(&a, &b, &w).await;
    a.settle().await.unwrap();
    assert_eq!(got.lock().unwrap()[0].ttl, 30);
    let has_read = |world: &World| {
        world.sent.iter().any(|effect|matches!(numera_grammers_secret_chat::framing::unwrap(&effect.outgoing.body).unwrap().message,DecryptedMessage::Service(s)if matches!(s.action,DecryptedMessageAction::ReadMessages(_))))
    };
    assert!(!has_read(&w.lock().unwrap()));
    let identity = got.lock().unwrap()[0].random_id;
    a.mark_read(id, vec![identity]).await.unwrap();
    assert!(has_read(&w.lock().unwrap()));
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
#[tokio::test]
async fn transient_file_preflight_does_not_expose_filename() {
    let (transport, _) = Fake::pair();
    let w = Arc::clone(&transport.world);
    let a = SecretChatManager::new(
        transport,
        TransientStorage::new(
            TestStorage::default(),
            "11".repeat(32),
            TransientLimits::default(),
        )
        .unwrap(),
        "11".repeat(32),
        Options::default(),
    )
    .unwrap();
    a.start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sentinel = "synthetic-confidential-filename.bin";
    let error = a
        .send_file(
            7,
            numera_grammers_secret_chat::media::FileSource::path(dir.path().join(sentinel)),
            numera_grammers_secret_chat::manager::SendFileOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(!error.to_string().contains(sentinel));
    assert!(!format!("{error:?}").contains(sentinel));
    assert!(w.lock().unwrap().sent.is_empty());
    a.stop().await.unwrap();
}
#[test]
fn transient_limits_reject_boolean_task_count() {
    let mut value = serde_json::to_value(TransientLimits::default()).unwrap();
    value["tasks"] = serde_json::json!(true);
    assert!(serde_json::from_value::<TransientLimits>(value).is_err());
    TransientLimits::default().validate().unwrap();
}
#[test]
fn transient_limits_reject_infinite_operation_deadline() {
    let limits = TransientLimits {
        operation_seconds: f64::INFINITY,
        ..Default::default()
    };
    assert!(limits.validate().is_err());
}
#[test]
fn transient_limits_reject_zero_attempts() {
    let limits = TransientLimits {
        attempts: 0,
        ..Default::default()
    };
    assert!(limits.validate().is_err());
}
#[tokio::test]
async fn task_budget_rejects_second_create_without_another_rpc() {
    let (transport, _) = Fake::pair();
    let w = Arc::clone(&transport.world);
    let gate = Arc::new(Gate::default());
    w.lock().unwrap().dh_gate = Some(Arc::clone(&gate));
    let limits = TransientLimits {
        tasks: 1,
        ..Default::default()
    };
    let a = SecretChatManager::new(
        transport,
        TransientStorage::new(TestStorage::default(), "11".repeat(32), limits).unwrap(),
        "11".repeat(32),
        Options::default(),
    )
    .unwrap();
    a.start().await.unwrap();
    let manager = a.clone();
    let task = tokio::spawn(async move { manager.create(peer(2000)).await });
    soon(gate.entered.notified()).await;
    assert!(a.create(peer(2000)).await.is_err());
    assert!(w.lock().unwrap().request_ids.is_empty());
    w.lock().unwrap().dh_gate = None;
    gate.release.notify_one();
    soon(task).await.unwrap().unwrap();
    assert_eq!(w.lock().unwrap().request_ids.len(), 1);
    a.stop().await.unwrap();
}
