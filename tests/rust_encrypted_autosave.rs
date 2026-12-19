#![allow(clippy::unwrap_used)]
#[allow(dead_code)]
#[path = "support_manager/mod.rs"]
mod support;

use numera_grammers_secret_chat::{
    autosave::AutoSave,
    files::FileKey,
    manager::{Options, SecretChatManager},
    media::{FileSource, MediaReference},
    storage::FileStorage,
    types::DecryptedMessageMediaDocument,
};
use serde_json::json;
use std::fs;

const KEY: [u8; 32] = [82; 32];

fn reference() -> MediaReference {
    let key = FileKey::new(&[1; 32], &[2; 32]).unwrap();
    MediaReference::new(
        7,
        &grammers_tl_types::types::EncryptedFile {
            id: 77,
            access_hash: 88,
            size: 16,
            dc_id: 2,
            key_fingerprint: key.fingerprint(),
        },
        &DecryptedMessageMediaDocument {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: 1,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: vec![],
            caption: String::new(),
        }
        .into(),
    )
    .unwrap()
}

#[test]
fn encrypted_autosave_preserves_rich_records_and_pending_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let open = || AutoSave::open_encrypted(dir.path(), KEY, "fixture owner".into()).unwrap();
    let archive = open();
    let message = json!({"v":1,"type":"message","id":1,"text":"private message fixture","entities":[{"_":"messageEntityBold","offset":0,"length":7}]});
    let service = json!({"v":1,"type":"service","id":2,"action":{"_":"decryptedMessageActionSetMessageTTL","ttl_seconds":30}});
    archive.append(7, &message).unwrap();
    archive.append(7, &service).unwrap();
    archive
        .owe(7, 1, &reference(), "private-attachment.bin")
        .unwrap();
    let chat = dir.path().join("7");
    let log = fs::read(chat.join("messages.enc")).unwrap();
    let pending = fs::read(chat.join("pending.enc")).unwrap();
    assert!(!log.windows(23).any(|w| w == b"private message fixture"));
    assert!(!pending.windows(22).any(|w| w == b"private-attachment.bin"));
    assert!(!chat.join("messages.jsonl").exists());
    assert!(!chat.join("pending.json").exists());
    drop(archive);
    let reopened = open();
    assert_eq!(reopened.read(7).unwrap(), [message, service]);
    let owed = reopened.owed_downloads().unwrap();
    assert_eq!(owed.len(), 1);
    assert_eq!(
        (owed[0].0, owed[0].1, owed[0].3.as_str()),
        (7, 1, "private-attachment.bin")
    );
    let bytes = b"plaintext attachment fixture";
    let mut source = FileSource::bytes(bytes.to_vec(), "fixture.bin")
        .unwrap()
        .open()
        .unwrap();
    let path = reopened.copy_source(7, 1, &mut source).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(reopened.read(7).unwrap()[0]["file"], json!(path));
    assert!(reopened.owed_downloads().unwrap().is_empty());
}

#[test]
fn encrypted_autosave_rejects_wrong_key_owner_version_and_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let owner = "fixture owner";
    let archive = AutoSave::open_encrypted(dir.path(), KEY, owner.into()).unwrap();
    archive
        .append(7, &json!({"id":2,"type":"service"}))
        .unwrap();
    assert!(AutoSave::open_encrypted(dir.path(), KEY, owner.into()).is_err());
    drop(archive);
    assert!(AutoSave::open_encrypted(dir.path(), [83; 32], owner.into()).is_err());
    assert!(AutoSave::open_encrypted(dir.path(), KEY, "different owner".into()).is_err());
    assert!(AutoSave::enabled(dir.path()).is_err());
    let path = dir.path().join("7/messages.enc");
    let raw = fs::read(&path).unwrap();
    let mut other_version = raw.clone();
    other_version[14] ^= 1;
    fs::write(&path, other_version).unwrap();
    assert!(AutoSave::open_encrypted(dir.path(), KEY, owner.into()).is_err());
    fs::write(&path, &raw[..raw.len() - 1]).unwrap();
    assert!(AutoSave::open_encrypted(dir.path(), KEY, owner.into()).is_err());
}

#[test]
fn encrypted_autosave_does_not_convert_existing_plaintext_history() {
    let dir = tempfile::tempdir().unwrap();
    let (archive, setting) = AutoSave::enabled(dir.path()).unwrap();
    let message = json!({"id":1,"type":"message","text":"plaintext fixture"});
    archive.append(7, &message).unwrap();
    let path = dir.path().join("7/messages.jsonl");
    let prior = fs::read(&path).unwrap();
    assert!(AutoSave::open_encrypted(dir.path(), KEY, "fixture owner".into()).is_err());
    assert_eq!(fs::read(path).unwrap(), prior);
    let (reopened, _) = AutoSave::load(Some(setting), None).unwrap();
    assert_eq!(reopened.read(7).unwrap(), [message]);
}

#[tokio::test]
async fn manager_restores_encrypted_autosave_without_plaintext_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let history = dir.path().join("archive");
    let state = dir.path().join("state.json");
    let (transport, _) = support::Fake::pair();
    let authorization = "11".repeat(32);
    let open = || AutoSave::open_encrypted(&history, KEY, authorization.clone()).unwrap();
    let new_encrypted = || {
        SecretChatManager::new_with_encrypted_autosave(
            transport.clone(),
            FileStorage::open(&state).unwrap(),
            authorization.clone(),
            Options::default(),
            open(),
        )
        .unwrap()
    };
    let manager = new_encrypted();
    manager.start().await.unwrap();
    assert_eq!(
        manager.auto_save_secret_chats().unwrap(),
        Some(history.canonicalize().unwrap())
    );
    manager.stop_auto_save_secret_chats().await.unwrap();
    manager.stop().await.unwrap();
    drop(manager);
    let manager = SecretChatManager::new(
        transport.clone(),
        FileStorage::open(&state).unwrap(),
        authorization.clone(),
        Options::default(),
    )
    .unwrap();
    assert!(manager.start().await.is_err());
    drop(manager);
    let reopened = new_encrypted();
    reopened.start().await.unwrap();
    assert_eq!(reopened.auto_save_secret_chats().unwrap(), None);
    reopened
        .start_auto_save_secret_chats(&history)
        .await
        .unwrap();
    assert_eq!(
        reopened.auto_save_secret_chats().unwrap(),
        Some(history.canonicalize().unwrap())
    );
    reopened.stop().await.unwrap();
    assert!(!dir.path().join("saved-secret-chats").exists());
}
