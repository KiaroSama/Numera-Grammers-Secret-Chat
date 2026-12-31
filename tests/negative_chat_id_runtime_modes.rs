#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use numera_grammers_secret_chat::autosave::{AutoSaveStore, SavedSecretMessage};
use numera_grammers_secret_chat::chat::{Chat, ChatState};
use numera_grammers_secret_chat::custody::{
    CustodyLimits, CustodyStorage, TransientLimits, TransientStorage,
};
use numera_grammers_secret_chat::storage::{
    EncryptedFileStorage, FileStorage, MemoryStorage, State, Storage, StoreMode,
};
use tempfile::tempdir;

const OWNER: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const STORE_KEY: [u8; 32] = [4; 32];
const IDS: [i32; 3] = [-698_877_786, -1, i32::MIN];

#[test]
fn canonical_stores_persist_and_reject_zero_chat_ids() {
    let dir = tempdir().unwrap();
    let enc_path = dir.path().join("durable.enc");
    let json_path = dir.path().join("durable.json");

    let mut enc = EncryptedFileStorage::open(enc_path.clone(), STORE_KEY).unwrap();
    let mut json_store = FileStorage::open(&json_path).unwrap();
    let mut mem = MemoryStorage::default();
    let mut state = State::empty(OWNER.into()).unwrap();
    for id in IDS {
        state
            .chats
            .insert(id, Chat::new(id, 10, 20, true, ChatState::Requested));
    }
    enc.commit(&state).unwrap();
    json_store.commit(&state).unwrap();
    mem.commit(&state).unwrap();
    drop((enc, json_store));

    let enc = EncryptedFileStorage::open(enc_path, STORE_KEY).unwrap();
    let json_store = FileStorage::open(&json_path).unwrap();
    for loaded in [
        enc.load().unwrap().unwrap(),
        json_store.load().unwrap().unwrap(),
        mem.load().unwrap().unwrap(),
    ] {
        for id in IDS {
            assert_eq!(loaded.chats[&id].id, id);
        }
    }

    let mut bad = state.clone();
    bad.chats
        .insert(0, Chat::new(0, 10, 20, true, ChatState::Requested));
    assert!(mem.commit(&bad).is_err());

    let mut bounded = CustodyStorage::new(
        MemoryStorage::default(),
        OWNER.into(),
        CustodyLimits::new(512, 4 * 1024 * 1024, 3600.0).unwrap(),
    )
    .unwrap();
    let mut bounded_state = State::empty(OWNER.into()).unwrap();
    bounded_state.mode = StoreMode::Bounded;
    for id in IDS {
        bounded_state
            .chats
            .insert(id, Chat::new(id, 10, 20, true, ChatState::Requested));
    }
    bounded.commit(&bounded_state).unwrap();
    let loaded = bounded.load().unwrap().unwrap();
    for id in IDS {
        assert_eq!(loaded.chats[&id].id, id);
    }

    let mut transient = TransientStorage::new(
        MemoryStorage::default(),
        OWNER.into(),
        TransientLimits::default(),
    )
    .unwrap();
    let mut transient_state = State::empty(OWNER.into()).unwrap();
    transient_state.mode = StoreMode::Protected;
    for id in IDS {
        transient_state
            .chats
            .insert(id, Chat::new(id, 10, 20, true, ChatState::Requested));
    }
    transient.commit(&transient_state).unwrap();
    let loaded = transient.load().unwrap().unwrap();
    for id in IDS {
        assert_eq!(loaded.chats[&id].id, id);
    }
}

#[test]
fn autosave_store_persists_negative_chat_ids() {
    let dir = tempdir().unwrap();
    let autosave_path = dir.path().join("autosave");
    let mut autosave = AutoSaveStore::open(autosave_path.clone(), STORE_KEY).unwrap();
    for id in IDS {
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
    drop(autosave);

    let autosave = AutoSaveStore::open(autosave_path, STORE_KEY).unwrap();
    for id in IDS {
        let saved = autosave.read_saved_messages(id, 1);
        assert_eq!(saved[0].chat_id, id);
        assert_eq!(saved[0].text, "saved text");
    }
}
