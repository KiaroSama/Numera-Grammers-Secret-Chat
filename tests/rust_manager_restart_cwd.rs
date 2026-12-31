#![allow(clippy::unwrap_used)]
//! Isolated integration binary for the test that mutates process current working directory.
#[path = "support_manager/mod.rs"]
mod support;

use numera_grammers_secret_chat::{
    manager::{Options, SecretChatManager},
    storage::{FileStorage, State},
};
use std::path::Path;
use support::Fake;

fn persisted(path: &Path) -> State {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn relative_state_and_archive_keep_original_directory_after_cwd_change() {
    struct Restore(std::path::PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }
    let previous = std::env::current_dir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let _restore = Restore(previous);
    let root = directory.path().canonicalize().unwrap();
    let original = root.join("original");
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&original).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    std::env::set_current_dir(&original).unwrap();
    let storage = FileStorage::open("state.json").unwrap();
    assert_eq!(storage.path(), original.join("state.json"));
    let (transport, _) = Fake::pair();
    let manager =
        SecretChatManager::new(transport, storage, "11".repeat(32), Options::default()).unwrap();
    std::env::set_current_dir(&elsewhere).unwrap();
    manager.start().await.unwrap();
    assert_eq!(
        manager.auto_save_secret_chats().unwrap(),
        Some(original.join("saved-secret-chats"))
    );
    assert!(!elsewhere.join("state.json").exists());
    assert_eq!(
        persisted(&original.join("state.json")).settings["auto_save_secret_chats"]["on"],
        true
    );
    manager.stop().await.unwrap();
}
