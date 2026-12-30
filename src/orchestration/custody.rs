use crate::custody::{CustodyMode, CustodyRecord, StoreCustodyLimits};
use crate::errors::SecretChatError;
use crate::media::parameter;
use crate::storage_file::MAX_STORE_BYTES;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

const MAX_TRACKED_CHATS: usize = 4096;
const CAPACITY_PAUSE: &str = "custody capacity reached; retained obligations require settlement";
const MANAGER_PAUSE: &str = "bounded custody manager is paused";
const MISSED_INGRESS: &str = "required ingress was missed while custody was paused";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledObligation {
    pub chat_id: i32,
    pub sequence_id: u64,
    pub payload_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementStatus {
    pub chat_id: i32,
    pub unsettled_count: usize,
    pub unsettled_bytes: usize,
    pub paused: bool,
    pub pause_reason: Option<String>,
}

#[derive(Default)]
struct Pause {
    capacity: bool,
    manager: bool,
    missed_ingress: bool,
}

impl Pause {
    fn reason(&self) -> Option<&'static str> {
        [
            (self.missed_ingress, MISSED_INGRESS),
            (self.manager, MANAGER_PAUSE),
            (self.capacity, CAPACITY_PAUSE),
        ]
        .into_iter()
        .find_map(|(active, reason)| active.then_some(reason))
    }
}

/// Caller-owned in-memory ledger for one bounded manager. Limits apply across chats.
/// Settlement leaves durable raw frames intact and sends no transport acknowledgment.
pub struct BoundedCustodySettlement {
    limits: StoreCustodyLimits,
    pending: BTreeMap<(i32, u64), Zeroizing<Box<[u8]>>>,
    pauses: BTreeMap<i32, Pause>,
    bytes: usize,
}

impl BoundedCustodySettlement {
    pub fn new(limits: StoreCustodyLimits) -> Result<Self, SecretChatError> {
        if !(1..=4096).contains(&limits.max_retained_messages)
            || !(1..=MAX_STORE_BYTES).contains(&limits.max_stored_bytes)
        {
            return Err(parameter("invalid bounded custody limits"));
        }
        Ok(Self {
            limits,
            pending: BTreeMap::new(),
            pauses: BTreeMap::new(),
            bytes: 0,
        })
    }

    /// Identical unsettled replays are harmless. The caller prevents replay
    /// after settlement and must not reuse sequence IDs.
    pub fn record_obligation(
        &mut self,
        chat_id: i32,
        sequence_id: u64,
        payload: Vec<u8>,
    ) -> Result<(), SecretChatError> {
        let len = payload.len();
        let payload = Zeroizing::new(payload);
        if chat_id == 0 {
            return Err(parameter("invalid bounded custody chat ID"));
        }
        let id = (chat_id, sequence_id);
        if let Some(old) = self.pending.get(&id) {
            if &***old == payload.as_slice() {
                return Ok(());
            }
            return Err(parameter("conflicting custody sequence payload"));
        }
        if let Some(reason) = self.pauses.get(&chat_id).and_then(Pause::reason) {
            return Err(paused(chat_id, reason));
        }
        if self.at_capacity() || len > self.limits.max_stored_bytes - self.bytes {
            self.pause_mut(chat_id)?.capacity = true;
            return Err(paused(chat_id, CAPACITY_PAUSE));
        }
        self.pending
            .insert(id, Zeroizing::new(payload.as_slice().into()));
        self.bytes += len;
        Ok(())
    }

    /// Returns metadata ordered by sequence ID, including while paused.
    pub fn poll_unsettled(
        &self,
        chat_id: i32,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<UnsettledObligation>, SecretChatError> {
        if !(1..=100).contains(&limit) {
            return Err(parameter("custody poll limit must be 1 through 100"));
        }
        Ok(self
            .pending
            .range((chat_id, 0)..=(chat_id, u64::MAX))
            .skip(offset)
            .take(limit)
            .map(|(&(_, sequence_id), payload)| UnsettledObligation {
                chat_id,
                sequence_id,
                payload_bytes: payload.len(),
            })
            .collect())
    }

    pub fn settle_delivery(
        &mut self,
        chat_id: i32,
        sequence_id: u64,
    ) -> Result<bool, SecretChatError> {
        if let Some(payload) = self.pending.remove(&(chat_id, sequence_id)) {
            self.bytes -= payload.len();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn settlement_status(&self, chat_id: i32) -> SettlementStatus {
        let pending = self.pending.range((chat_id, 0)..=(chat_id, u64::MAX));
        let reason = self.pauses.get(&chat_id).and_then(Pause::reason);
        SettlementStatus {
            chat_id,
            unsettled_count: pending.clone().count(),
            unsettled_bytes: pending.map(|(_, payload)| payload.len()).sum(),
            paused: reason.is_some(),
            pause_reason: reason.map(str::to_owned),
        }
    }

    /// Applies `BoundedSecretChatManager::custody_status`. A missed-ingress
    /// pause stays latched even if a later snapshot is unpaused.
    pub fn observe_manager_status(
        &mut self,
        record: &CustodyRecord,
    ) -> Result<(), SecretChatError> {
        let chat_id = i32::try_from(record.chat_id())
            .map_err(|_| parameter("invalid bounded custody chat ID"))?;
        if chat_id == 0 || record.mode() != CustodyMode::Bounded {
            return Err(parameter("invalid bounded manager record"));
        }
        if record.is_paused() {
            let pause = self.pause_mut(chat_id)?;
            pause.manager = true;
            pause.missed_ingress |= record.pause_reason() == Some(MISSED_INGRESS);
        } else if let Some(pause) = self.pauses.get_mut(&chat_id) {
            pause.manager = false;
            if pause.reason().is_none() {
                self.pauses.remove(&chat_id);
            }
        }
        Ok(())
    }

    /// Clears only a local capacity pause. It never resumes the manager itself.
    pub fn resume_if_under_limits(&mut self, chat_id: i32) -> Result<(), SecretChatError> {
        if let Some(pause) = self.pauses.get(&chat_id)
            && (pause.missed_ingress || pause.manager)
        {
            return Err(paused(chat_id, pause.reason().unwrap_or(MANAGER_PAUSE)));
        }
        if self.at_capacity() {
            return Err(paused(chat_id, CAPACITY_PAUSE));
        }
        self.pauses.remove(&chat_id);
        Ok(())
    }
    fn at_capacity(&self) -> bool {
        self.pending.len() >= self.limits.max_retained_messages
            || self.bytes >= self.limits.max_stored_bytes
    }
    fn pause_mut(&mut self, chat_id: i32) -> Result<&mut Pause, SecretChatError> {
        if self.pauses.len() == MAX_TRACKED_CHATS && !self.pauses.contains_key(&chat_id) {
            return Err(parameter("custody pause tracking ceiling reached"));
        }
        Ok(self.pauses.entry(chat_id).or_default())
    }
}

fn paused(chat_id: i32, state: &str) -> SecretChatError {
    SecretChatError::ChatNotReady {
        chat_id: i64::from(chat_id),
        state: state.into(),
    }
}
