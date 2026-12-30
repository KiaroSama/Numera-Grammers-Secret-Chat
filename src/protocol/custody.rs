//! Operator controls retain storage-owned continuity metadata and cached state.
use super::*;
use crate::custody::{CustodyStorage, PauseReason, PauseStatus};
impl<S: Storage> Protocol<CustodyStorage<S>> {
    pub fn custody_status(&self, id: i32) -> Result<PauseStatus> {
        self.storage.status(id)
    }
    pub(crate) fn reload_from_storage(&mut self) -> Result<()> {
        let Some(state) = self.storage.resume_storage()? else {
            return Err(Error::InvalidState);
        };
        self.state = state;
        Ok(())
    }
    pub fn pause_custody(&mut self, id: i32, reason: PauseReason, lost: bool) -> Result<()> {
        let result = self.storage.pause(id, reason, lost);
        if let Some(view) = self.storage.committed_view() {
            self.state = view;
        }
        result
    }
    pub fn resume_custody(&mut self, id: i32) -> Result<()> {
        let result = self.storage.resume(id);
        if let Some(view) = self.storage.committed_view() {
            self.state = view;
        }
        result
    }
    pub(crate) fn paused_custody_ids(&self) -> Vec<i32> {
        self.state
            .chats
            .iter()
            .filter_map(|(id, chat)| chat.paused.then_some(*id))
            .collect()
    }
    pub fn check_custody(&mut self) -> Result<Vec<i32>> {
        self.check_custody_at(crate::custody::now()?)
    }
    pub(crate) fn check_custody_at(&mut self, now_ms: u64) -> Result<Vec<i32>> {
        let result = self.storage.check_custody_at(now_ms);
        if let Some(view) = self.storage.committed_view() {
            self.state = view;
        }
        result
    }
}
