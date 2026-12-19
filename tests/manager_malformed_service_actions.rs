#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

#[allow(dead_code)]
#[path = "support_manager/mod.rs"]
mod support;

use std::sync::{Arc, Mutex, atomic::Ordering};

use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    Serializable,
    chat::{Chat, ChatState, Outgoing},
    crypto::{Direction, SharedKey, encrypt_frame},
    enums,
    error::{CloseReason, Error},
    framing,
    manager::{Event, Options, SecretChatManager},
    storage::{State, Storage},
    types,
};
use support::{Fake, TestStorage};

const ID: i32 = 7;

fn key() -> SharedKey {
    SharedKey::from_slice(&[7; 256]).unwrap()
}

fn text_message() -> enums::DecryptedMessage {
    types::DecryptedMessage {
        no_webpage: false,
        silent: false,
        random_id: 11,
        ttl: 0,
        message: "ordinary message".into(),
        media: None,
        entities: None,
        via_bot_name: None,
        reply_to_random_id: None,
        grouped_id: None,
    }
    .into()
}

fn inbound_frame(message: enums::DecryptedMessage, seq: i32) -> Vec<u8> {
    let body = framing::wrap(message, 46, 1, seq * 2).unwrap().to_bytes();
    encrypt_frame(&key(), &body, Direction::Responder).unwrap()
}

fn service_frame(action: enums::DecryptedMessageAction) -> Vec<u8> {
    inbound_frame(
        types::DecryptedMessageService {
            random_id: 10,
            action,
        }
        .into(),
        0,
    )
}

async fn setup(legacy_outbox: bool) -> (SecretChatManager<TestStorage, Fake>, TestStorage) {
    let mut store = TestStorage::default();
    let auth = "11".repeat(32);
    let mut state = State::empty(auth.clone()).unwrap();
    let mut chat = Chat::new(ID, 101, 202, true, ChatState::Ready);
    chat.adopt_key(key()).unwrap();
    if legacy_outbox {
        let body = framing::wrap(text_message(), 46, 0, 1).unwrap().to_bytes();
        chat.out_seq_no = 1;
        chat.outbox.insert(
            1,
            Outgoing {
                seq_no: 1,
                random_id: 11,
                frame: encrypt_frame(&key(), &body, Direction::Initiator).unwrap(),
                body: Vec::new(),
                failures: 0,
                service: false,
                file: None,
                pending: false,
                obligation_generation: 0,
            },
        );
    }
    state.chats.insert(ID, chat);
    store.commit(&state).unwrap();
    let (transport, _) = Fake::pair();
    let manager =
        SecretChatManager::new(transport, store.clone(), auth, Options::default()).unwrap();
    manager.start().await.unwrap();
    (manager, store)
}

async fn assert_fatal(
    action: enums::DecryptedMessageAction,
    legacy_outbox: bool,
    reason: &'static str,
) {
    let (manager, store) = setup(legacy_outbox).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    for name in ["ChatClosed", "DecryptFailed", "MessageReceived"] {
        let events = Arc::clone(&events);
        manager
            .on(name, "record_event", move |event| {
                let reason = match event {
                    Event::ChatClosed { reason, .. } => Some(reason),
                    _ => None,
                };
                events.lock().unwrap().push((event.name(), reason));
                Ok(())
            })
            .unwrap();
    }
    let update = tl::types::UpdateNewEncryptedMessage {
        message: tl::types::EncryptedMessage {
            random_id: 10,
            chat_id: ID,
            date: 0,
            bytes: service_frame(action),
            file: tl::enums::EncryptedFile::Empty,
        }
        .into(),
        qts: 1,
    }
    .into();
    manager.handle_update(&update).await;
    assert!(
        manager
            .receive(ID, &inbound_frame(text_message(), 1), None, 0)
            .await
            .is_err()
    );
    let state = store.load().unwrap().unwrap();
    assert_eq!(state.chats[&ID].state, ChatState::Closed);
    assert_eq!(state.chats[&ID].closed_reason, Some(CloseReason::Protocol));
    assert!(state.chats[&ID].service_deliveries.is_empty());
    assert_eq!(
        *events.lock().unwrap(),
        [("ChatClosedEvent", Some(reason)), ("DecryptFailed", None)]
    );
    manager.stop().await.unwrap();
}

#[tokio::test]
async fn negative_notify_layer_closes_chat_without_head_of_line_deadlock() {
    assert_fatal(
        types::DecryptedMessageActionNotifyLayer { layer: -1 }.into(),
        false,
        "peer announced an invalid secret-chat layer",
    )
    .await;
}

#[tokio::test]
async fn negative_set_message_ttl_closes_chat_without_deadlock() {
    assert_fatal(
        types::DecryptedMessageActionSetMessageTtl { ttl_seconds: -1 }.into(),
        false,
        "peer announced a negative message TTL",
    )
    .await;
}

#[tokio::test]
async fn flush_history_on_empty_legacy_outbox_body_closes_chat() {
    assert_fatal(
        enums::DecryptedMessageAction::FlushHistory,
        true,
        "peer history deletion cannot rewrite legacy retained sends",
    )
    .await;
}

#[tokio::test]
async fn storage_failure_during_service_delivery_preserves_chat_for_retry() {
    let (manager, store) = setup(false).await;
    let commits = store.commits.load(Ordering::Acquire);
    store.fail_on_commit.store(commits + 2, Ordering::Release);
    let frame =
        service_frame(types::DecryptedMessageActionSetMessageTtl { ttl_seconds: 60 }.into());
    assert_eq!(
        manager.receive(ID, &frame, None, 0).await,
        Err(Error::Storage)
    );
    let snapshot = store.load().unwrap().unwrap();
    let chat = &snapshot.chats[&ID];
    assert_eq!(chat.state, ChatState::Ready);
    assert_eq!(chat.ttl, 0);
    assert_eq!(chat.service_deliveries[&0].applied, None);

    manager
        .receive(ID, &inbound_frame(text_message(), 1), None, 0)
        .await
        .unwrap();
    let snapshot = store.load().unwrap().unwrap();
    assert_eq!(snapshot.chats[&ID].ttl, 60);
    assert!(snapshot.chats[&ID].service_deliveries.is_empty());
    assert_eq!(
        manager.read_history(ID, 1).unwrap()[0].text,
        "ordinary message"
    );
    manager.stop().await.unwrap();
}
