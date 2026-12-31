//! Structural diagnostics, safe applied-batch compaction, and explicit paused-chat retirement.

use super::{coordinator::DurableIngress, ledger::now};
use crate::{
    error::{Error, Result},
    storage::SecretRecord,
};
use grammers_session::updates::durable;
use grammers_tl_types::{self as tl, Serializable};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Non-secret structural pressure metrics for a [`DurableIngress`] ledger.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IngressDiagnostics {
    pub total_bytes: usize,
    pub batch_count: usize,
    pub input_count: usize,
    pub deferred_rows_by_chat: BTreeMap<i32, usize>,
    pub oldest_batch_age_ms: u64,
}

fn secret_chat_id(update: &tl::enums::Update) -> Option<i32> {
    match update {
        tl::enums::Update::Encryption(e) => Some(e.chat.id()),
        tl::enums::Update::NewEncryptedMessage(e) => Some(match &e.message {
            tl::enums::EncryptedMessage::Message(m) => m.chat_id,
            tl::enums::EncryptedMessage::Service(m) => m.chat_id,
        }),
        _ => None,
    }
}

impl DurableIngress {
    /// Inspect non-secret ledger size, batch counts, per-chat deferred rows, and oldest batch age.
    pub fn ledger_diagnostics(&self) -> Result<IngressDiagnostics> {
        let core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.released || core.failed {
            return Err(Error::Storage);
        }
        let ts = now()?;
        let mut deferred_rows_by_chat: BTreeMap<i32, usize> = BTreeMap::new();
        let mut oldest_batch_age_ms = 0u64;
        for batch in &core.ledger.batches {
            oldest_batch_age_ms = oldest_batch_age_ms.max(ts.saturating_sub(batch.created_ms));
            let output = batch.updates()?;
            for (idx, (update, _)) in output.0.into_iter().enumerate() {
                if idx < batch.cursor || batch.applied.contains(&idx) {
                    continue;
                }
                if let Some(chat_id) = secret_chat_id(&update) {
                    *deferred_rows_by_chat.entry(chat_id).or_default() += 1;
                }
            }
        }
        let total_bytes = crate::counting_writer::json_encoded_len(&core.ledger)
            .map_err(|_| Error::InvalidState)?;
        Ok(IngressDiagnostics {
            total_bytes,
            batch_count: core.ledger.batches.len(),
            input_count: core.ledger.inputs_len(),
            deferred_rows_by_chat,
            oldest_batch_age_ms,
        })
    }

    /// Compact partially applied batches by stripping already-applied updates and redundant raw
    /// envelopes while preserving every unapplied update, receipt identity, and `receipt_frontier`.
    ///
    /// Returns the number of batches compacted.
    pub fn compact_applied_batches(&self) -> Result<usize> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.released || core.failed {
            return Err(Error::Storage);
        }
        let mut ledger = core.ledger.clone();
        let mut compacted_count = 0usize;
        for batch in &mut ledger.batches {
            if batch.applied.is_empty() || core.active_apply_batches.contains_key(&batch.id) {
                continue;
            }
            let output = batch.updates()?;
            let total = output.0.len();
            if batch.cursor >= total {
                continue;
            }
            let remaining_updates: Vec<_> = output
                .0
                .into_iter()
                .enumerate()
                .filter(|(idx, _)| *idx >= batch.cursor && !batch.applied.contains(idx))
                .map(|(_, entry)| entry)
                .collect();
            if remaining_updates.is_empty() {
                continue;
            }
            let narrowed = (remaining_updates, output.1, output.2);
            let encoded = durable::encode_output(&narrowed).map_err(|_| Error::InvalidState)?;
            batch
                .original_output_hash
                .get_or_insert_with(|| Sha256::digest(batch.output.as_bytes()).into());
            batch.output = SecretRecord::new(encoded);
            batch.envelope = SecretRecord::new(Vec::new());
            batch.request = SecretRecord::new(Vec::new());
            batch.before = SecretRecord::new(Vec::new());
            batch.after = SecretRecord::new(Vec::new());
            batch.cursor = 0;
            batch.applied.clear();
            batch.compacted = true;
            batch.set_cached_output_len(narrowed.0.len());
            compacted_count += 1;
        }
        if compacted_count > 0 {
            ledger.prune_completed()?;
            let state = core.state.clone();
            core.persist(state, ledger)?;
        }
        Ok(compacted_count)
    }

    /// Atomically mark an already-paused chat permanently non-resumable (`control.lost = true`)
    /// and retire every pending ingress row targeting `chat_id`, then prune completed batches.
    ///
    /// Refuses with `Error::ChatState` if the chat is not currently paused.
    pub(crate) fn retire_paused_chat_ingress_atomic(&self, chat_id: i32) -> Result<usize> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.released || core.failed {
            return Err(Error::Storage);
        }
        let mut state = core.state.clone();
        crate::custody::mark_paused_chat_lost_in_state(&mut state, chat_id)?;
        let mut ledger = core.ledger.clone();
        let mut retired = 0usize;
        let batch_ids: Vec<u64> = ledger.batches.iter().map(|b| b.id).collect();
        for batch_id in batch_ids {
            let marks = {
                let Some(batch) = ledger.batches.iter().find(|b| b.id == batch_id) else {
                    continue;
                };
                let output = batch.updates()?;
                let mut rows = Vec::new();
                for (idx, (update, _)) in output.0.into_iter().enumerate() {
                    if idx < batch.cursor || batch.applied.contains(&idx) {
                        continue;
                    }
                    if secret_chat_id(&update) == Some(chat_id) {
                        rows.push((idx, <[u8; 32]>::from(Sha256::digest(update.to_bytes()))));
                    }
                }
                rows
            };
            if !marks.is_empty() {
                retired += marks.len();
                ledger.mark_batch_indices(batch_id, &marks)?;
            }
        }
        ledger.prune_completed()?;
        core.persist(state, ledger)?;
        Ok(retired)
    }
}
