use crate::autosave::{AutoSaveStore, SavedSecretMessage};
use crate::errors::SecretChatError;
use tokio::sync::Mutex;

/// Stores only messages explicitly passed by the caller after protocol processing.
/// No background task or protocol hook is installed. Existing store opt-ins persist.
pub struct AutoSaveSubscription(Mutex<AutoSaveStore>);

impl AutoSaveSubscription {
    pub fn new(store: AutoSaveStore) -> Self {
        Self(Mutex::new(store))
    }

    pub async fn subscribe_chat(&self, chat_id: i32) -> Result<(), SecretChatError> {
        self.0.lock().await.start_auto_save(chat_id)
    }

    pub async fn unsubscribe_chat(&self, chat_id: i32) -> Result<(), SecretChatError> {
        self.0.lock().await.stop_auto_save(chat_id)
    }

    pub async fn is_subscribed(&self, chat_id: i32) -> bool {
        self.0.lock().await.is_auto_save_enabled(chat_id)
    }

    /// An archive write error is separate from protocol success. Once the lock is
    /// acquired the synchronous store operation runs to completion.
    pub async fn on_message(&self, msg: SavedSecretMessage) -> Result<bool, SecretChatError> {
        self.0.lock().await.record_message(msg)
    }

    pub async fn read_history(&self, chat_id: i32, limit: usize) -> Vec<SavedSecretMessage> {
        self.0.lock().await.read_saved_messages(chat_id, limit)
    }
}
