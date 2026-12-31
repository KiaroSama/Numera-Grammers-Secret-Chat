#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;

use numera_grammers_secret_chat::{
    manager::{Event, Options, SecretChatManager},
    storage::{
        EncryptedFileStorage, FileStorage, MemoryStorage, State, Storage,
        migrate_plaintext_to_encrypted,
    },
};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};
use support::{Fake, peer, pump};

const KEY: [u8; 32] = [71; 32];

fn manager(transport: Fake, path: &Path) -> SecretChatManager<EncryptedFileStorage, Fake> {
    SecretChatManager::new(
        transport,
        EncryptedFileStorage::open(path.to_owned(), KEY).unwrap(),
        "11".repeat(32),
        Options::default(),
    )
    .unwrap()
}

#[tokio::test]
async fn encrypted_file_storage_roundtrips_secret_chat_manager_without_plaintext_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.bin");
    let (transport, peer_transport) = Fake::pair();
    let world = Arc::clone(&transport.world);
    let a = manager(transport.clone(), &path);
    let b = SecretChatManager::new(
        peer_transport,
        MemoryStorage::default(),
        "22".repeat(32),
        Options::default(),
    )
    .unwrap();
    a.start().await.unwrap();
    b.start().await.unwrap();
    let id = a.create(peer(2000)).await.unwrap().id;
    pump(&a, &b, &world).await;
    b.accept(id).await.unwrap();
    pump(&a, &b, &world).await;
    let texts = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&texts);
    b.on("MessageReceived", "texts", move |event| {
        if let Event::MessageReceived(message) = event {
            sink.lock().unwrap().push(message.text.clone());
        }
        Ok(())
    })
    .unwrap();
    a.send_message(id, "before encrypted restart", None, None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    a.stop().await.unwrap();
    let state = EncryptedFileStorage::open(path.clone(), KEY)
        .unwrap()
        .load()
        .unwrap()
        .unwrap();
    let shared_key = state.chats[&id].key.as_ref().unwrap();
    let raw = fs::read(&path).unwrap();
    assert!(!raw.windows(256).any(|window| window == shared_key.expose()));
    let key_hex = hex::encode(shared_key.expose());
    assert!(
        !raw.windows(key_hex.len())
            .any(|window| window == key_hex.as_bytes())
    );
    let text = b"before encrypted restart";
    assert!(!raw.windows(text.len()).any(|window| window == text));
    assert!(
        !raw.windows(64)
            .any(|window| window == state.authorization.as_bytes())
    );
    let revived = manager(transport, &path);
    revived.start().await.unwrap();
    revived
        .send_message(id, "after encrypted restart", None, None)
        .await
        .unwrap();
    pump(&revived, &b, &world).await;
    assert_eq!(
        *texts.lock().unwrap(),
        ["before encrypted restart", "after encrypted restart"]
    );
    revived.stop().await.unwrap();
    b.stop().await.unwrap();
    assert!(!dir.path().join("saved-secret-chats").exists());
}

#[test]
fn encrypted_file_storage_rejects_wrong_key_tampering_and_zero_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.bin");
    assert!(EncryptedFileStorage::open(path.clone(), [0; 32]).is_err());
    assert!(EncryptedFileStorage::open("relative.bin".into(), KEY).is_err());
    let mut store = EncryptedFileStorage::open(path.clone(), KEY).unwrap();
    assert!(EncryptedFileStorage::open(path.clone(), KEY).is_err());
    let mut state = State::empty("11".repeat(32)).unwrap();
    let text = "retained ciphertext canary";
    state
        .settings
        .insert("fixture".into(), serde_json::json!(text));
    store.commit(&state).unwrap();
    drop(store);
    assert!(EncryptedFileStorage::open(path.clone(), [72; 32]).is_err());
    let raw = fs::read(&path).unwrap();
    assert!(
        !raw.windows(text.len())
            .any(|window| window == text.as_bytes())
    );
    for index in [0, 16, raw.len() - 1] {
        let mut modified = raw.clone();
        modified[index] ^= 1;
        fs::write(&path, modified).unwrap();
        assert!(EncryptedFileStorage::open(path.clone(), KEY).is_err());
    }
    fs::write(&path, &raw[..raw.len() - 1]).unwrap();
    assert!(EncryptedFileStorage::open(path, KEY).is_err());
}

#[tokio::test]
async fn migrate_plaintext_to_encrypted_preserves_chats_and_refuses_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let plaintext = dir.path().join("state.json");
    let encrypted = dir.path().join("state.bin");
    let (transport, peer_transport) = Fake::pair();
    let world = Arc::clone(&transport.world);
    let a = SecretChatManager::new(
        transport,
        FileStorage::open(&plaintext).unwrap(),
        "11".repeat(32),
        Options::default(),
    )
    .unwrap();
    let b = SecretChatManager::new(
        peer_transport,
        MemoryStorage::default(),
        "22".repeat(32),
        Options::default(),
    )
    .unwrap();
    a.start().await.unwrap();
    b.start().await.unwrap();
    let id = a.create(peer(2000)).await.unwrap().id;
    pump(&a, &b, &world).await;
    b.accept(id).await.unwrap();
    pump(&a, &b, &world).await;
    a.stop().await.unwrap();
    b.stop().await.unwrap();
    let prior = fs::read(&plaintext).unwrap();
    assert_eq!(
        migrate_plaintext_to_encrypted(&plaintext, &encrypted, KEY).unwrap(),
        1
    );
    assert_eq!(fs::read(&plaintext).unwrap(), prior);
    let raw = fs::read(&encrypted).unwrap();
    assert!(migrate_plaintext_to_encrypted(&plaintext, &encrypted, KEY).is_err());
    assert!(migrate_plaintext_to_encrypted(&plaintext, &plaintext, KEY).is_err());
    assert_eq!(fs::read(&encrypted).unwrap(), raw);
    let state = EncryptedFileStorage::open(encrypted, KEY)
        .unwrap()
        .load()
        .unwrap()
        .unwrap();
    assert!(state.chats.contains_key(&id));
    let original = FileStorage::open(plaintext)
        .unwrap()
        .load()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(state).unwrap(),
        serde_json::to_value(original).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn encrypted_file_storage_refuses_public_permissions_and_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.bin");
    let state = State::empty("11".repeat(32)).unwrap();
    EncryptedFileStorage::open(path.clone(), KEY)
        .unwrap()
        .commit(&state)
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let alias = dir.path().join("alias.bin");
    symlink(&path, &alias).unwrap();
    assert!(EncryptedFileStorage::open(alias, KEY).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(EncryptedFileStorage::open(path, KEY).is_err());
}
