//! Encrypted journal data. This module never implements Debug for held bodies.
use crate::{
    custody::IngressLimits,
    error::{Error, Result},
    storage::{SecretRecord, State},
};
use grammers_mtsender::IngressReceiptKind;
use grammers_session::updates::{MessageBoxes, UpdateAndPeers, durable};
use grammers_tl_types as tl;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
pub(super) const RECORD: &str = "ingress/journal-v1";
const MAX_CLOCK_SKEW_MS: u64 = 60_000;

pub(super) enum CaptureOutcome {
    Unchanged,
    CheckpointOnly,
    Batch(u64),
}

#[cfg(test)]
impl CaptureOutcome {
    pub(super) fn batch_id(self) -> Option<u64> {
        match self {
            Self::Batch(id) => Some(id),
            Self::Unchanged | Self::CheckpointOnly => None,
        }
    }
}

pub(super) fn is_secret_update(update: &tl::enums::Update) -> bool {
    matches!(
        update,
        tl::enums::Update::Encryption(_) | tl::enums::Update::NewEncryptedMessage(_)
    )
}

pub(super) fn is_manager_dispatched_update(update: &tl::enums::Update) -> bool {
    matches!(
        update,
        tl::enums::Update::Encryption(_)
            | tl::enums::Update::NewEncryptedMessage(_)
            | tl::enums::Update::EncryptedMessagesRead(_)
            | tl::enums::Update::EncryptedChatTyping(_)
    )
}

pub(super) fn has_secret_updates(output: &UpdateAndPeers) -> bool {
    output.0.iter().any(|(update, _)| is_secret_update(update))
}

pub(super) fn is_channel_only_update(update: &tl::enums::Update) -> bool {
    matches!(
        update,
        tl::enums::Update::NewChannelMessage(_)
            | tl::enums::Update::EditChannelMessage(_)
            | tl::enums::Update::DeleteChannelMessages(_)
            | tl::enums::Update::ReadChannelInbox(_)
            | tl::enums::Update::ReadChannelOutbox(_)
            | tl::enums::Update::ReadChannelDiscussionInbox(_)
            | tl::enums::Update::ReadChannelDiscussionOutbox(_)
            | tl::enums::Update::ChannelMessageViews(_)
            | tl::enums::Update::ChannelMessageForwards(_)
            | tl::enums::Update::ChannelTooLong(_)
            | tl::enums::Update::PinnedChannelMessages(_)
            | tl::enums::Update::ChannelReadMessagesContents(_)
            | tl::enums::Update::ChannelWebPage(_)
            | tl::enums::Update::Channel(_)
    )
}

pub(super) fn is_channel_only_output(output: &UpdateAndPeers) -> bool {
    !output.0.is_empty() && output.0.iter().all(|(u, _)| is_channel_only_update(u))
}

pub(super) fn is_channel_only_live(input: &grammers_session::updates::UpdatesLike) -> bool {
    use grammers_session::updates::UpdatesLike;
    match input {
        UpdatesLike::Captured(captured) => is_channel_only_live(&captured.update),
        UpdatesLike::AffectedChannelMessages { .. } => true,
        UpdatesLike::Updates(tl::enums::Updates::Updates(batch)) => {
            !batch.updates.is_empty() && batch.updates.iter().all(is_channel_only_update)
        }
        UpdatesLike::Updates(tl::enums::Updates::Combined(batch)) => {
            !batch.updates.is_empty() && batch.updates.iter().all(is_channel_only_update)
        }
        UpdatesLike::Updates(tl::enums::Updates::UpdateShort(short)) => {
            is_channel_only_update(&short.update)
        }
        _ => false,
    }
}

#[cold]
#[inline(never)]
pub(super) fn live_encrypted_meta(
    input: &grammers_session::updates::UpdatesLike,
) -> Option<(i32, i32, i32)> {
    use grammers_session::updates::UpdatesLike;
    let first_qts = |updates: &[tl::enums::Update]| {
        updates.iter().find_map(|u| match u {
            tl::enums::Update::NewEncryptedMessage(m) => Some(m.qts),
            _ => None,
        })
    };
    match input {
        UpdatesLike::Captured(captured) => live_encrypted_meta(&captured.update),
        UpdatesLike::Updates(tl::enums::Updates::UpdateShort(short)) => match &short.update {
            tl::enums::Update::NewEncryptedMessage(m) => Some((m.qts, 0, 0)),
            _ => None,
        },
        UpdatesLike::Updates(tl::enums::Updates::Updates(batch)) => {
            first_qts(&batch.updates).map(|qts| (qts, batch.seq, batch.seq))
        }
        UpdatesLike::Updates(tl::enums::Updates::Combined(batch)) => {
            first_qts(&batch.updates).map(|qts| (qts, batch.seq_start, batch.seq))
        }
        _ => None,
    }
}

pub(super) fn output_has_encrypted_message(output: &UpdateAndPeers) -> bool {
    output
        .0
        .iter()
        .any(|(u, _)| matches!(u, tl::enums::Update::NewEncryptedMessage(_)))
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    Live,
    Difference,
    ChannelDifference,
}
impl TryFrom<IngressReceiptKind> for ReceiptKind {
    type Error = Error;
    fn try_from(kind: IngressReceiptKind) -> Result<Self> {
        match kind {
            IngressReceiptKind::Live => Ok(Self::Live),
            IngressReceiptKind::Difference => Ok(Self::Difference),
            IngressReceiptKind::ChannelDifference => Ok(Self::ChannelDifference),
            _ => Err(Error::InvalidState),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngressBatch {
    pub id: u64,
    pub identity: String,
    pub kind: ReceiptKind,
    #[serde(with = "super::ledger_v2::record")]
    pub envelope: SecretRecord,
    #[serde(with = "super::ledger_v2::record")]
    pub request: SecretRecord,
    #[serde(with = "super::ledger_v2::record")]
    pub before: SecretRecord,
    #[serde(with = "super::ledger_v2::record")]
    pub after: SecretRecord,
    #[serde(with = "super::ledger_v2::record")]
    pub output: SecretRecord,
    pub cursor: usize,
    #[serde(deserialize_with = "crate::storage::strict::deserialize_unique_set")]
    pub applied: BTreeSet<usize>,
    pub created_ms: u64,
    #[serde(default)]
    pub compacted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_output_hash: Option<[u8; 32]>,
    #[serde(skip)]
    validated_output_len: Option<usize>,
}
impl IngressBatch {
    pub fn updates(&self) -> Result<UpdateAndPeers> {
        durable::decode_output(self.output.as_bytes()).map_err(|_| Error::InvalidState)
    }
    pub(super) fn set_cached_output_len(&mut self, len: usize) {
        self.validated_output_len = Some(len);
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputReceipt {
    id: u64,
    #[serde(with = "super::ledger_v2::record")]
    envelope: SecretRecord,
    created_ms: u64,
    #[serde(skip)]
    validated: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ledger {
    version: u32,
    #[serde(with = "super::ledger_v2::opt_record")]
    pub checkpoint: Option<SecretRecord>,
    #[serde(default)]
    receipt_frontier: Option<i32>,
    next_id: u64,
    pub batches: Vec<IngressBatch>,
    #[serde(default)]
    inputs: Vec<InputReceipt>,
    pub paused: bool,
}
impl Default for Ledger {
    fn default() -> Self {
        Self {
            version: 2,
            checkpoint: None,
            receipt_frontier: None,
            next_id: 1,
            batches: vec![],
            inputs: vec![],
            paused: false,
        }
    }
}
pub(super) fn now() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|value| u64::try_from(value.as_millis()).ok())
        .ok_or(Error::Storage)
}
fn reject(check: &'static str, error: Error) -> Error {
    tracing::warn!(check, "DurableIngress ledger rejected");
    error
}
impl Ledger {
    pub(super) fn inputs_len(&self) -> usize {
        self.inputs.len()
    }
    pub(super) fn has_inputs(&self) -> bool {
        !self.inputs.is_empty()
    }
    pub fn stage_live(&mut self, envelope: Vec<u8>, limits: &IngressLimits) -> Result<()> {
        if self.paused || envelope.len() > limits.batch_bytes {
            return Err(Error::Capacity);
        }
        if self
            .inputs
            .iter()
            .any(|row| row.envelope.as_bytes() == envelope)
        {
            return Ok(());
        }
        durable::decode_live(&envelope).map_err(|_| Error::InvalidState)?;
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(Error::Capacity)?;
        self.inputs.push(InputReceipt {
            id,
            envelope: SecretRecord::new(envelope),
            created_ms: now()?,
            validated: true,
        });
        self.check_budget(limits)
    }
    pub fn pending_live(&self) -> Result<Vec<grammers_session::updates::UpdatesLike>> {
        self.inputs
            .iter()
            .map(|row| {
                durable::decode_live(row.envelope.as_bytes()).map_err(|_| Error::InvalidState)
            })
            .collect()
    }
    pub fn peek_first_live(&self) -> Result<Option<grammers_session::updates::UpdatesLike>> {
        self.inputs
            .first()
            .map(|row| {
                durable::decode_live(row.envelope.as_bytes()).map_err(|_| Error::InvalidState)
            })
            .transpose()
    }
    pub(super) fn is_machine_unchanged(
        &self,
        before: &[u8],
        after: &[u8],
        envelope: &[u8],
        output: &UpdateAndPeers,
        limits: &IngressLimits,
    ) -> Result<bool> {
        if before != after {
            return Ok(false);
        }
        if !envelope.is_empty() || !output.0.is_empty() {
            return Err(reject("machine_invariant", Error::InvalidState));
        }
        if before
            != self
                .checkpoint()
                .map_err(|e| reject("missing_checkpoint", e))?
        {
            return Err(reject("checkpoint_mismatch", Error::Paused));
        }
        self.check_size(limits)
            .map_err(|e| reject("retained_size", e))?;
        let next = MessageBoxes::from_durable_checkpoint(after)
            .map_err(|_| reject("decode_next", Error::InvalidState))?;
        let frontier = self.frontier().map_err(|e| reject("frontier", e))?;
        if next.session_state().qts != frontier {
            return Err(reject("machine_invariant", Error::InvalidState));
        }
        Ok(true)
    }
    pub fn load(state: &State, limits: &IngressLimits) -> Result<Self> {
        let mut ledger: Self = match state.private_records.get(RECORD) {
            Some(row) => serde_json::from_slice(row.as_bytes()).map_err(|_| Error::InvalidState)?,
            None if state.chats.is_empty() && state.private_records.is_empty() => Self::default(),
            None => return Err(Error::InvalidState),
        };
        ledger.validate_and_cache(limits)?;
        Ok(ledger)
    }
    pub fn checkpoint(&self) -> Result<&[u8]> {
        self.checkpoint
            .as_ref()
            .map(SecretRecord::as_bytes)
            .ok_or(Error::IngressUnavailable)
    }
    pub fn frontier(&self) -> Result<i32> {
        let qts = MessageBoxes::from_durable_checkpoint(self.checkpoint()?)
            .map_err(|_| Error::InvalidState)?
            .session_state()
            .qts;
        if self.receipt_frontier != Some(qts) {
            return Err(Error::InvalidState);
        }
        Ok(qts)
    }
    fn validate_and_cache(&mut self, limits: &IngressLimits) -> Result<()> {
        let _ = self.encode_validated(limits)?;
        for input in &mut self.inputs {
            input.validated = true;
        }
        for batch in &mut self.batches {
            if batch.validated_output_len.is_none() {
                let count = batch
                    .updates()
                    .map_err(|e| reject("validate_batch_output", e))?
                    .0
                    .len();
                batch.validated_output_len = Some(count);
            }
        }
        Ok(())
    }
    pub fn encode_validated(&self, limits: &IngressLimits) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        limits.validate()?;
        if !matches!(self.version, 1 | 2) || self.next_id == 0 {
            return Err(reject("validate_header", Error::InvalidState));
        }
        if let Some(checkpoint) = &self.checkpoint {
            let qts = MessageBoxes::from_durable_checkpoint(checkpoint.as_bytes())
                .map_err(|_| reject("validate_checkpoint", Error::InvalidState))?
                .session_state()
                .qts;
            if self.receipt_frontier != Some(qts) {
                return Err(reject("validate_frontier", Error::InvalidState));
            }
        } else if !self.batches.is_empty()
            || !self.inputs.is_empty()
            || self.receipt_frontier.is_some()
        {
            return Err(reject("validate_empty_checkpoint", Error::InvalidState));
        }
        let timestamp = now()?;
        let max_created_ms = timestamp.saturating_add(MAX_CLOCK_SKEW_MS);
        let mut ids = BTreeSet::new();
        let mut identities = BTreeSet::new();
        for input in &self.inputs {
            if input.id == 0
                || input.id >= self.next_id
                || !ids.insert(input.id)
                || input.created_ms == 0
                || input.created_ms > max_created_ms
                || input.envelope.as_bytes().len() > limits.batch_bytes
            {
                return Err(reject("validate_input", Error::InvalidState));
            }
            if !input.validated {
                durable::decode_live(input.envelope.as_bytes())
                    .map_err(|_| reject("validate_input_decode", Error::InvalidState))?;
            }
        }
        for batch in &self.batches {
            if batch.id == 0
                || batch.id >= self.next_id
                || !ids.insert(batch.id)
                || batch.identity.len() != 64
                || !batch.identity.bytes().all(|b| b.is_ascii_hexdigit())
                || !identities.insert(&batch.identity)
                || batch.created_ms == 0
            {
                return Err(reject("validate_batch_header", Error::InvalidState));
            }
            if batch.created_ms > max_created_ms {
                return Err(reject("validate_batch_future", Error::InvalidState));
            }
            if batch.envelope.as_bytes().len() > limits.batch_bytes {
                return Err(reject("validate_batch_bytes", Error::InvalidState));
            }
            let count = if let Some(cached_count) = batch.validated_output_len {
                cached_count
            } else {
                if !batch.compacted {
                    MessageBoxes::from_durable_checkpoint(batch.before.as_bytes())
                        .map_err(|_| reject("validate_batch_before", Error::InvalidState))?;
                    MessageBoxes::from_durable_checkpoint(batch.after.as_bytes())
                        .map_err(|_| reject("validate_batch_after", Error::InvalidState))?;
                }
                batch
                    .updates()
                    .map_err(|e| reject("validate_batch_output", e))?
                    .0
                    .len()
            };
            if batch.cursor > count
                || batch.applied.iter().any(|index| *index >= count)
                || (0..batch.cursor).any(|i| !batch.applied.contains(&i))
                || batch.applied.contains(&batch.cursor)
            {
                return Err(reject("validate_batch_cursor", Error::InvalidState));
            }
        }
        if self.batches.len() + self.inputs.len() > limits.records {
            return Err(Error::Capacity);
        }
        let encoded = {
            let mut normalized = self.clone();
            normalized.version = 2;
            zeroize::Zeroizing::new(
                serde_json::to_vec(&normalized)
                    .map_err(|_| reject("validate_encode", Error::InvalidState))?,
            )
        };
        if encoded.len() > limits.bytes {
            return Err(Error::Capacity);
        }
        Ok(encoded)
    }
    pub fn check_size(&self, limits: &IngressLimits) -> Result<()> {
        if self.batches.len() + self.inputs.len() > limits.records
            || crate::counting_writer::json_encoded_len(self).map_err(|_| Error::InvalidState)?
                > limits.bytes
        {
            return Err(Error::Capacity);
        }
        Ok(())
    }
    pub fn check_budget(&self, limits: &IngressLimits) -> Result<()> {
        self.check_size(limits)?;
        let timestamp = now()?;
        if self.batches.iter().any(|batch| {
            timestamp.saturating_sub(batch.created_ms) as f64 >= limits.age_seconds * 1000.0
        }) || self.inputs.iter().any(|row| {
            timestamp.saturating_sub(row.created_ms) as f64 >= limits.age_seconds * 1000.0
        }) {
            return Err(Error::Paused);
        }
        Ok(())
    }
    pub fn bootstrap(&mut self, checkpoint: Vec<u8>) -> Result<()> {
        if self.checkpoint.is_some() || !self.batches.is_empty() || !self.inputs.is_empty() {
            return Err(Error::IngressUnavailable);
        }
        let qts = MessageBoxes::from_durable_checkpoint(&checkpoint)
            .map_err(|_| Error::InvalidState)?
            .session_state()
            .qts;
        self.receipt_frontier = Some(qts);
        self.checkpoint = Some(SecretRecord::new(checkpoint));
        Ok(())
    }
    pub fn bootstrap_state(&mut self, after: Vec<u8>, limits: &IngressLimits) -> Result<()> {
        if self.paused || !self.batches.is_empty() || !self.inputs.is_empty() {
            return Err(Error::IngressUnavailable);
        }
        let current = MessageBoxes::from_durable_checkpoint(self.checkpoint()?)
            .map_err(|_| Error::InvalidState)?;
        let current_state = current.session_state();
        if !current.is_empty()
            || current_state.pts != 0
            || current_state.qts != 0
            || current_state.date != 0
        {
            return Err(Error::IngressUnavailable);
        }
        let next =
            MessageBoxes::from_durable_checkpoint(&after).map_err(|_| Error::InvalidState)?;
        let next_state = next.session_state();
        if next_state.pts < 0 || next_state.qts < 0 || next_state.date < 0 {
            return Err(Error::InvalidState);
        }
        self.receipt_frontier = Some(next_state.qts);
        self.checkpoint = Some(SecretRecord::new(after));
        self.check_size(limits)
    }
    pub fn capture(
        &mut self,
        (before, after): (&[u8], &[u8]),
        kind: IngressReceiptKind,
        envelope: &[u8],
        request: &[u8],
        output: &UpdateAndPeers,
        limits: &IngressLimits,
    ) -> Result<CaptureOutcome> {
        if self.paused {
            return Err(reject("paused", Error::Paused));
        }
        if before
            != self
                .checkpoint()
                .map_err(|e| reject("missing_checkpoint", e))?
        {
            return Err(reject("checkpoint_mismatch", Error::Paused));
        }
        let retained = kind == IngressReceiptKind::Machine
            || kind == IngressReceiptKind::Live
                && self
                    .inputs
                    .iter()
                    .any(|input| input.envelope.as_bytes() == envelope);
        if retained {
            self.check_size(limits)
                .map_err(|e| reject("retained_size", e))?;
        } else {
            self.check_budget(limits).map_err(|e| reject("budget", e))?;
        }
        let next = MessageBoxes::from_durable_checkpoint(after)
            .map_err(|_| reject("decode_next", Error::InvalidState))?;
        let previous = MessageBoxes::from_durable_checkpoint(before)
            .map_err(|_| reject("decode_prev", Error::InvalidState))?;
        let frontier = self.frontier().map_err(|e| reject("frontier", e))?;
        let next_qts = next.session_state().qts;
        if next_qts < frontier {
            tracing::warn!(
                check = "sequence_qts",
                before_qts = previous.session_state().qts,
                after_qts = next_qts,
                frontier_qts = frontier,
                "DurableIngress ledger rejected"
            );
            return Err(Error::Sequence);
        }
        let prev_pts = previous.session_state().pts;
        let next_pts = next.session_state().pts;
        if next_pts < prev_pts {
            tracing::warn!(
                check = "sequence_pts",
                before_pts = prev_pts,
                after_pts = next_pts,
                "DurableIngress ledger rejected"
            );
            return Err(Error::Sequence);
        }
        if kind == IngressReceiptKind::Machine {
            if next.session_state().qts != self.frontier()?
                || !envelope.is_empty()
                || !output.0.is_empty()
            {
                return Err(reject("machine_invariant", Error::InvalidState));
            }
            if before == after {
                return Ok(CaptureOutcome::Unchanged);
            }
            self.checkpoint = Some(SecretRecord::new(after.to_vec()));
            self.check_size(limits)
                .map_err(|e| reject("machine_size", e))?;
            return Ok(CaptureOutcome::CheckpointOnly);
        }
        if envelope.len() > limits.batch_bytes {
            return Err(reject("batch_bytes", Error::Capacity));
        }
        let kind = ReceiptKind::try_from(kind).map_err(|e| reject("invalid_kind", e))?;
        let input = if kind == ReceiptKind::Live {
            self.inputs
                .iter()
                .position(|row| row.envelope.as_bytes() == envelope)
                .map(|index| self.inputs.remove(index))
        } else {
            None
        };
        let identity = super::ledger_v2::identity(kind, envelope, request);
        if kind == ReceiptKind::ChannelDifference && !has_secret_updates(output) {
            self.receipt_frontier = Some(next_qts);
            self.checkpoint = Some(SecretRecord::new(after.to_vec()));
            self.check_size(limits)
                .map_err(|e| reject("channel_size_after", e))?;
            return Ok(if before == after {
                CaptureOutcome::Unchanged
            } else {
                CaptureOutcome::CheckpointOnly
            });
        }
        if kind == ReceiptKind::Live
            && (output.0.is_empty() || is_channel_only_output(output))
            && !next.has_secondary_gap()
            && !self.batches.iter().any(|batch| batch.identity == identity)
        {
            self.receipt_frontier = Some(next_qts);
            self.checkpoint = Some(SecretRecord::new(after.to_vec()));
            self.check_size(limits)
                .map_err(|e| reject("live_volatile_size_after", e))?;
            return Ok(if before == after && input.is_none() {
                CaptureOutcome::Unchanged
            } else {
                CaptureOutcome::CheckpointOnly
            });
        }
        let encoded = durable::encode_output(output)
            .map_err(|_| reject("encode_output", Error::InvalidState))?;
        let mut original_age = None;
        if let Some(index) = self
            .batches
            .iter()
            .position(|batch| batch.identity == identity)
        {
            let batch = &self.batches[index];
            let matches_original = batch.output.as_bytes() == encoded
                || (batch.compacted
                    && batch.original_output_hash == Some(Sha256::digest(&encoded).into()));
            if output.0.is_empty() || matches_original {
                self.receipt_frontier = Some(next.session_state().qts);
                self.checkpoint = Some(SecretRecord::new(after.to_vec()));
                return Ok(CaptureOutcome::Batch(batch.id));
            }
            if !batch
                .updates()
                .map_err(|e| reject("duplicate_decode", e))?
                .0
                .is_empty()
            {
                // No checkpoint may advance past an ambiguous replacement of
                // already-held output. The owning transaction retains its input.
                return Err(reject("duplicate_conflict", Error::Sequence));
            }
            // The earlier possible-gap receipt had no updates. Give recovered
            // output a fresh receipt ID so receivers that saw its empty tuple
            // replay the newly materialized events as well.
            original_age = Some(batch.created_ms);
            self.batches.remove(index);
        }
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| reject("id_overflow", Error::Capacity))?;
        self.batches.push(IngressBatch {
            id,
            identity,
            kind,
            envelope: SecretRecord::new(envelope.to_vec()),
            request: SecretRecord::new(request.to_vec()),
            before: SecretRecord::new(before.to_vec()),
            after: SecretRecord::new(after.to_vec()),
            output: SecretRecord::new(encoded),
            cursor: 0,
            applied: BTreeSet::new(),
            created_ms: original_age
                .map_or_else(|| input.map_or_else(now, |row| Ok(row.created_ms)), Ok)?,
            compacted: false,
            original_output_hash: None,
            validated_output_len: Some(output.0.len()),
        });
        self.receipt_frontier = Some(next.session_state().qts);
        self.checkpoint = Some(SecretRecord::new(after.to_vec()));
        self.check_size(limits)
            .map_err(|e| reject("size_after", e))?;
        Ok(CaptureOutcome::Batch(id))
    }
    pub fn mark(&mut self, id: u64, index: usize, hash: &[u8; 32]) -> Result<()> {
        self.mark_batch_indices(id, &[(index, *hash)])
    }
    pub fn mark_batch_indices(&mut self, id: u64, marks: &[(usize, [u8; 32])]) -> Result<()> {
        let batch = self
            .batches
            .iter_mut()
            .find(|batch| batch.id == id)
            .ok_or(Error::InvalidState)?;
        let output = batch.updates()?;
        use grammers_tl_types::Serializable;
        for (index, hash) in marks {
            let (update, _) = output.0.get(*index).ok_or(Error::InvalidState)?;
            if <[u8; 32]>::from(Sha256::digest(update.to_bytes())) != *hash {
                return Err(Error::InvalidState);
            }
            batch.applied.insert(*index);
        }
        while batch.applied.contains(&batch.cursor) {
            batch.cursor += 1;
        }
        Ok(())
    }
    pub fn prune_completed(&mut self) -> Result<()> {
        let mut remaining = Vec::new();
        for batch in self.batches.drain(..) {
            if batch.cursor < batch.updates()?.0.len() {
                remaining.push(batch);
            }
        }
        self.batches = remaining;
        Ok(())
    }
}
