use super::{
    EncryptedIngressStorage, application,
    ledger::{
        CaptureOutcome, IngressBatch, Ledger, has_secret_updates, is_channel_only_output,
        is_secret_update, live_encrypted_meta, output_has_encrypted_message,
    },
};
use crate::{
    binding::AuthorizationBinding,
    chat::ChatState,
    crypto::random_bytes,
    custody::IngressLimits,
    error::{Error, Result},
    storage::{State, Storage},
};
use grammers_client::Client;
use grammers_mtsender::{DurableIngressHook, IngressReceiptKind, SenderPool, SenderPoolFatHandle};
use grammers_session::{
    storages::MemorySession,
    types::{PeerId, PeerInfo},
    updates::UpdateAndPeers,
};
use grammers_tl_types::{self as tl, Serializable};
use sha2::Digest;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

const LARGE_LEDGER_LOG_BYTES: usize = 1_000_000;
const VOLATILE_ID_BIT: u64 = 1u64 << 63;

fn log_ledger_shape(
    rate: &mut super::rate_limit::WarnRateState,
    event: &'static str,
    ledger: &Ledger,
    ledger_bytes: usize,
) {
    let emit_warn = rate.allow_ledger_shape(super::rate_limit::monotonic_secs_now(), ledger_bytes);
    if !emit_warn && !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let checkpoint_bytes = ledger.checkpoint.as_ref().map_or(0, |c| c.as_bytes().len());
    let (entries, gap_updates, getting_diff) = ledger
        .checkpoint
        .as_ref()
        .and_then(|c| {
            grammers_session::updates::MessageBoxes::from_durable_checkpoint(c.as_bytes()).ok()
        })
        .map_or((0, 0, 0), |m| m.durable_shape());
    if emit_warn {
        tracing::warn!(
            event,
            batches = ledger.batches.len(),
            checkpoint_bytes,
            ledger_bytes,
            entries,
            gap_updates,
            getting_diff,
            "DurableIngress ledger shape"
        );
    } else {
        tracing::debug!(
            event,
            batches = ledger.batches.len(),
            checkpoint_bytes,
            ledger_bytes,
            entries,
            gap_updates,
            getting_diff,
            "DurableIngress ledger shape"
        );
    }
}

#[cold]
#[inline(never)]
fn warn_unmaterialized_live_encrypted(before: &[u8], after: &[u8], envelope: &[u8]) {
    let Ok(live) = grammers_session::updates::durable::decode_live(envelope) else {
        return;
    };
    let Some((incoming_qts, incoming_seq_start, incoming_seq)) = live_encrypted_meta(&live) else {
        return;
    };
    let before_box = grammers_session::updates::MessageBoxes::from_durable_checkpoint(before).ok();
    let before_state = before_box.as_ref().map(|m| m.session_state());
    let before_qts = before_state.as_ref().map_or(0, |s| s.qts);
    let before_seq = before_state.as_ref().map_or(0, |s| s.seq);
    let after_box = grammers_session::updates::MessageBoxes::from_durable_checkpoint(after).ok();
    let after_qts = after_box.as_ref().map_or(0, |m| m.session_state().qts);
    let has_secondary_gap = after_box
        .as_ref()
        .is_some_and(grammers_session::updates::MessageBoxes::has_secondary_gap);
    let getting_diff_secondary = after_box
        .as_ref()
        .is_some_and(grammers_session::updates::MessageBoxes::getting_diff_secondary);
    let getting_diff_total = after_box.as_ref().map_or(0, |m| m.durable_shape().2);
    tracing::warn!(
        incoming_qts,
        before_qts,
        after_qts,
        before_seq,
        incoming_seq_start,
        incoming_seq,
        has_secondary_gap,
        getting_diff_secondary,
        getting_diff_total,
        "DurableIngress live encrypted message yielded no immediate output"
    );
}

#[cold]
#[inline(never)]
fn warn_deferred_or_retired_encrypted(
    rate: &mut super::rate_limit::WarnRateState,
    reason: &'static str,
) {
    if rate.allow_interval(
        reason,
        super::rate_limit::monotonic_secs_now(),
        super::rate_limit::WARN_RATE_LIMIT_SECS,
    ) {
        tracing::warn!(
            reason,
            "DurableIngress deferred or retired encrypted message row"
        );
    } else {
        tracing::debug!(
            reason,
            "DurableIngress deferred or retired encrypted message row"
        );
    }
}

fn is_unresumable_tombstone(state: &State, id: i32) -> bool {
    if state
        .chats
        .get(&id)
        .is_some_and(|chat| chat.state == ChatState::Closed || chat.closed_reason.is_some())
    {
        return true;
    }
    let Some(record) = state.private_records.get("custody/v1") else {
        return false;
    };
    let Ok(controls) = serde_json::from_slice::<serde_json::Value>(record.as_bytes()) else {
        return false;
    };
    controls
        .get(id.to_string())
        .and_then(|entry| entry.get("lost"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

pub(super) struct Core {
    pub backend: EncryptedIngressStorage,
    pub state: State,
    pub ledger: Ledger,
    pub limits: IngressLimits,
    pub attached: bool,
    pub(super) attachment: Option<Ledger>,
    pub verified: bool,
    pub stopped: bool,
    pub released: bool,
    pub failed: bool,
    key_reader: Option<Client>,
    pub proof: Option<(i64, bool)>,
    pub storage_claimed: bool,
    pub(super) issued: BTreeMap<u64, (i32, [u8; 32])>,
    pub(super) next_permit: u64,
    pub(super) warn_rate: super::rate_limit::WarnRateState,
    pub(super) volatile_replay: VecDeque<(u64, UpdateAndPeers)>,
    pub(super) volatile_live: VecDeque<grammers_session::updates::UpdatesLike>,
    pub(super) next_volatile_id: u64,
}
impl Core {
    pub fn ready(&self) -> Result<()> {
        if !self.attached || self.stopped || self.released || self.failed {
            return Err(Error::IngressUnavailable);
        }
        self.check_session()?;
        // Loading and every successful mutation validate the installed ledger.
        // Unrelated RPC admission must not reserialize retained payloads.
        Ok(())
    }
    pub fn check_session(&self) -> Result<()> {
        let client = self.key_reader.as_ref().ok_or(Error::IngressUnavailable)?;
        self.backend.binding().check_client_key(client)
    }
    pub fn persist(&mut self, mut state: State, ledger: Ledger) -> Result<()> {
        let mut encoded = ledger
            .encode_validated(&self.limits)
            .inspect_err(|_| tracing::warn!(step = "validate", "DurableIngress persist failed"))?;
        let encoded_len = encoded.len();
        state.private_records.insert(
            super::ledger::RECORD.into(),
            crate::storage::SecretRecord::new(std::mem::take(&mut *encoded)),
        );
        if let Err(error) = self.backend.commit(&state) {
            tracing::warn!(step = "commit", "DurableIngress persist failed");
            self.failed = true;
            return Err(error);
        }
        if encoded_len >= LARGE_LEDGER_LOG_BYTES {
            log_ledger_shape(&mut self.warn_rate, "persist", &ledger, encoded_len);
        }
        self.state = state;
        self.ledger = ledger;
        Ok(())
    }
    fn mark_row(&mut self, batch: u64, index: usize, update: &tl::enums::Update) -> Result<()> {
        let hash = sha2::Sha256::digest(update.to_bytes()).into();
        let mut ledger = self.ledger.clone();
        ledger.mark(batch, index, &hash)?;
        self.persist(self.state.clone(), ledger)
    }
    fn creation_pending(&self, creating: bool) -> bool {
        creating
            || self
                .state
                .private_records
                .keys()
                .any(|name| name.starts_with("pending-create/"))
    }
    pub(super) fn capture(
        &mut self,
        before: &[u8],
        after: &[u8],
        kind: IngressReceiptKind,
        envelope: &[u8],
        request: &[u8],
        output: &UpdateAndPeers,
    ) -> Result<Option<u64>> {
        self.ready()?;
        if kind == IngressReceiptKind::Machine
            && self
                .ledger
                .is_machine_unchanged(before, after, envelope, output, &self.limits)?
        {
            return Ok(None);
        }
        let mut ledger = self.ledger.clone();
        let outcome = ledger.capture(
            (before, after),
            kind,
            envelope,
            request,
            output,
            &self.limits,
        )?;
        if kind == IngressReceiptKind::Live && !output_has_encrypted_message(output) {
            warn_unmaterialized_live_encrypted(before, after, envelope);
        }
        match outcome {
            CaptureOutcome::Unchanged => {}
            CaptureOutcome::CheckpointOnly | CaptureOutcome::Batch(_) => {
                self.persist(self.state.clone(), ledger)?;
            }
        }
        match outcome {
            CaptureOutcome::Batch(id) => Ok(Some(id)),
            CaptureOutcome::Unchanged | CaptureOutcome::CheckpointOnly
                if (kind == IngressReceiptKind::ChannelDifference
                    && !has_secret_updates(output)
                    && !output.0.is_empty())
                    || (kind == IngressReceiptKind::Live && is_channel_only_output(output)) =>
            {
                let id = self.next_volatile_id;
                self.next_volatile_id = id.wrapping_add(1) | VOLATILE_ID_BIT;
                if self.volatile_replay.len() >= self.limits.records {
                    self.volatile_replay.pop_front();
                }
                self.volatile_replay.push_back((id, output.clone()));
                Ok(Some(id))
            }
            CaptureOutcome::Unchanged | CaptureOutcome::CheckpointOnly => Ok(None),
        }
    }
}
/// Owns the encrypted receipt journal and its single secret-protocol writer.
/// Prepare on the original caller-owned pool before starting its runner.
pub struct DurableIngress {
    pub(super) core: Mutex<Core>,
    pub(super) owner: u64,
    prepare_lock: tokio::sync::Mutex<()>,
    pub(super) notification: Arc<tokio::sync::Notify>,
}
impl DurableIngress {
    pub fn new(backend: EncryptedIngressStorage, limits: IngressLimits) -> Result<Arc<Self>> {
        limits.validate()?;
        if limits.bytes > backend.max_bytes() {
            return Err(Error::Capacity);
        }
        let state = backend.load()?.ok_or(Error::InvalidState)?;
        let ledger = Ledger::load(&state, &limits)?;
        let initial_bytes = state
            .private_records
            .get(super::ledger::RECORD)
            .map_or(0, |record| record.as_bytes().len());
        let mut warn_rate = super::rate_limit::WarnRateState::default();
        if initial_bytes >= LARGE_LEDGER_LOG_BYTES {
            log_ledger_shape(&mut warn_rate, "open", &ledger, initial_bytes);
        }
        let owner = u64::from_le_bytes(random_bytes()?);
        Ok(Arc::new(Self {
            core: Mutex::new(Core {
                backend,
                state,
                ledger,
                limits,
                attached: false,
                attachment: None,
                verified: false,
                stopped: false,
                released: false,
                failed: false,
                key_reader: None,
                proof: None,
                storage_claimed: false,
                issued: BTreeMap::new(),
                next_permit: 1,
                warn_rate,
                volatile_replay: VecDeque::new(),
                volatile_live: VecDeque::new(),
                next_volatile_id: VOLATILE_ID_BIT,
            }),
            owner,
            prepare_lock: tokio::sync::Mutex::new(()),
            notification: Arc::new(tokio::sync::Notify::new()),
        }))
    }
    pub fn binding(&self) -> Result<AuthorizationBinding> {
        Ok(self
            .core
            .lock()
            .map_err(|_| Error::Storage)?
            .backend
            .binding()
            .clone())
    }
    pub(crate) fn verified_binding(&self) -> Result<AuthorizationBinding> {
        let core = self.core.lock().map_err(|_| Error::Storage)?;
        core.ready()?;
        if !core.verified {
            return Err(Error::Authorization);
        }
        Ok(core.backend.binding().clone())
    }
    pub async fn transport(
        self: &Arc<Self>,
        client: grammers_client::Client,
    ) -> Result<crate::transport::GrammersTransport> {
        self.verify_client(&client).await?;
        Ok(crate::transport::GrammersTransport::from_verified_ingress(
            client,
            Arc::clone(self),
        ))
    }
    /// `baseline` is an explicit previously verified MessageBoxes snapshot.
    /// A reconstructed journal refuses replacement baselines.
    pub async fn prepare(
        self: &Arc<Self>,
        pool: &SenderPoolFatHandle,
        baseline: Option<Vec<u8>>,
    ) -> Result<()> {
        let _serial = self.prepare_lock.lock().await;
        {
            let mut core = self.core.lock().map_err(|_| Error::Storage)?;
            if core.attached || core.stopped || core.released || core.failed {
                return Err(Error::IngressUnavailable);
            }
            // A client retaining this pool's hook would form an ownership cycle.
            let detached = SenderPool::new(Arc::new(MemorySession::default()), pool.api_id);
            let mut handle = detached.handle;
            handle.session = Arc::clone(&pool.session);
            let key_reader = Client::new(handle);
            core.backend.binding().check_client_key(&key_reader)?;
            core.key_reader = Some(key_reader);
        }
        let known = pool
            .session
            .peer(PeerId::self_user())
            .await
            .map_err(|_| Error::Authorization)?;
        let binding = self.binding()?;
        if let Some(peer) = known
            && !matches!(peer,PeerInfo::User{id,..} if id==binding.user_id())
        {
            return Err(Error::Authorization);
        }
        {
            let mut core = self.core.lock().map_err(|_| Error::Storage)?;
            let mut ledger = core.ledger.clone();
            match (ledger.checkpoint.is_some(), baseline) {
                (false, Some(baseline)) => {
                    ledger.bootstrap(baseline)?;
                }
                (true, None) => {}
                _ => return Err(Error::IngressUnavailable),
            }
            core.attachment = Some(ledger);
        }
        if pool
            .install_durable_ingress(Arc::clone(self) as Arc<dyn DurableIngressHook>)
            .is_err()
        {
            let mut core = self.core.lock().map_err(|_| Error::Storage)?;
            core.attached = false;
            core.attachment = None;
            return Err(Error::IngressUnavailable);
        }
        Ok(())
    }
    /// Prove the exact Client uses the prepared original pool. No new Client,
    /// connection, session import or authorization is constructed here.
    pub async fn verify_client(&self, client: &grammers_client::Client) -> Result<()> {
        let nonce = i64::from_le_bytes(random_bytes()?);
        let binding = {
            let mut core = self.core.lock().map_err(|_| Error::Storage)?;
            core.ready()?;
            if core.verified || core.proof.is_some() {
                return Err(Error::IngressUnavailable);
            }
            let binding = core.backend.binding().clone();
            binding.check_client_key(client)?;
            core.proof = Some((nonce, false));
            binding
        };
        struct ProofGuard<'a> {
            ingress: &'a DurableIngress,
            nonce: i64,
        }
        impl Drop for ProofGuard<'_> {
            fn drop(&mut self) {
                if let Ok(mut core) = self.ingress.core.lock()
                    && core.proof.is_some_and(|proof| proof.0 == self.nonce)
                {
                    core.proof = None;
                }
            }
        }
        let _proof = ProofGuard {
            ingress: self,
            nonce,
        };
        let result = client.invoke(&tl::functions::Ping { ping_id: nonce }).await;
        let observed = {
            let core = self.core.lock().map_err(|_| Error::Storage)?;
            core.proof == Some((nonce, true))
        };
        if !observed || !matches!(result,Ok(tl::enums::Pong::Pong(pong)) if pong.ping_id==nonce) {
            self.core.lock().map_err(|_| Error::Storage)?.proof = None;
            return Err(Error::Authorization);
        }
        let verified = crate::transport::GrammersTransport::new(client.clone())
            .verified_binding(binding.generation())
            .await?;
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        core.ready()?;
        if verified != binding || core.proof != Some((nonce, true)) {
            return Err(Error::Authorization);
        }
        core.verified = true;
        core.proof = None;
        Ok(())
    }
    pub fn checkpoint(&self) -> Result<Vec<u8>> {
        Ok(self
            .core
            .lock()
            .map_err(|_| Error::Storage)?
            .ledger
            .checkpoint()?
            .to_vec())
    }
    pub fn pending_batches(&self) -> Result<Vec<IngressBatch>> {
        Ok(self
            .core
            .lock()
            .map_err(|_| Error::Storage)?
            .ledger
            .batches
            .clone())
    }
    pub(crate) fn row_applied(&self, batch: u64, index: usize) -> Result<bool> {
        let core = self.core.lock().map_err(|_| Error::Storage)?;
        Ok(core
            .ledger
            .batches
            .iter()
            .find(|row| row.id == batch)
            .is_none_or(|row| index < row.cursor || row.applied.contains(&index)))
    }
    pub fn limits(&self) -> Result<IngressLimits> {
        Ok(self.core.lock().map_err(|_| Error::Storage)?.limits.clone())
    }
    /// Check a committed encrypted message and retire it atomically if terminal.
    pub(crate) fn message_ready(&self, batch: u64, index: usize, creating: bool) -> Result<bool> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.stopped || core.released || core.failed {
            return Err(Error::IngressUnavailable);
        }
        let row = core
            .ledger
            .batches
            .iter()
            .find(|row| row.id == batch)
            .ok_or(Error::InvalidState)?;
        let output = row.updates()?;
        let update = &output.0.get(index).ok_or(Error::InvalidState)?.0;
        Self::message_ready_locked(&mut core, batch, index, update, creating)
    }
    /// Check a pre-decoded encrypted message row without re-decoding the whole batch.
    pub(crate) fn message_ready_with_update(
        &self,
        batch: u64,
        index: usize,
        update: &tl::enums::Update,
        creating: bool,
    ) -> Result<bool> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.stopped || core.released || core.failed {
            return Err(Error::IngressUnavailable);
        }
        Self::message_ready_locked(&mut core, batch, index, update, creating)
    }
    fn message_ready_locked(
        core: &mut Core,
        batch: u64,
        index: usize,
        update: &tl::enums::Update,
        creating: bool,
    ) -> Result<bool> {
        let tl::enums::Update::NewEncryptedMessage(message) = update else {
            return Err(Error::IngressUnavailable);
        };
        let id = match &message.message {
            tl::enums::EncryptedMessage::Message(message) => message.chat_id,
            tl::enums::EncryptedMessage::Service(message) => message.chat_id,
        };
        if id == 0 {
            return Err(Error::IngressUnavailable);
        }
        match core.state.chats.get(&id) {
            Some(_) if is_unresumable_tombstone(&core.state, id) => {
                warn_deferred_or_retired_encrypted(&mut core.warn_rate, "tombstone");
            }
            Some(chat) => {
                let paused = chat.paused;
                let ready = !paused && matches!(chat.state, ChatState::Ready | ChatState::Rekeying);
                if !ready {
                    warn_deferred_or_retired_encrypted(
                        &mut core.warn_rate,
                        if paused { "paused" } else { "not_ready" },
                    );
                }
                return Ok(ready);
            }
            None if core.creation_pending(creating) => {
                warn_deferred_or_retired_encrypted(&mut core.warn_rate, "creating");
                return Ok(false);
            }
            None => {
                warn_deferred_or_retired_encrypted(&mut core.warn_rate, "unknown_chat");
            }
        }
        core.mark_row(batch, index, update)?;
        Ok(false)
    }
    /// Retire a late encrypted chat update belonging to an unresumable closed tombstone.
    pub(crate) fn acknowledge_tombstone_encryption(
        &self,
        batch: u64,
        index: usize,
    ) -> Result<bool> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.stopped || core.released || core.failed {
            return Err(Error::IngressUnavailable);
        }
        let row = core
            .ledger
            .batches
            .iter()
            .find(|row| row.id == batch)
            .ok_or(Error::InvalidState)?;
        let output = row.updates()?;
        let update = &output.0.get(index).ok_or(Error::InvalidState)?.0;
        let tl::enums::Update::Encryption(enc) = update else {
            return Ok(false);
        };
        if !is_unresumable_tombstone(&core.state, enc.chat.id()) {
            return Ok(false);
        }
        core.mark_row(batch, index, update)?;
        Ok(true)
    }
    /// Non-secret updates have no secret-protocol mutation to couple. This does
    /// not settle any external cloud-send/callback obligation.
    pub fn acknowledge_nonsecret(&self, batch: u64, index: usize) -> Result<()> {
        self.acknowledge_without_protocol(batch, index, false, false)
    }
    /// The manager must supply its actual in-flight creation status. Known
    /// chats and quarantined early terminal events require protocol application.
    pub fn acknowledge_unknown_discarded(
        &self,
        batch: u64,
        index: usize,
        creation_in_flight: bool,
    ) -> Result<()> {
        self.acknowledge_without_protocol(batch, index, true, creation_in_flight)
    }
    fn acknowledge_without_protocol(
        &self,
        batch: u64,
        index: usize,
        terminal: bool,
        creating: bool,
    ) -> Result<()> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.stopped || core.released || core.failed {
            return Err(Error::IngressUnavailable);
        }
        let row = core
            .ledger
            .batches
            .iter()
            .find(|row| row.id == batch)
            .ok_or(Error::InvalidState)?;
        let output = row.updates()?;
        let update = &output.0.get(index).ok_or(Error::InvalidState)?.0;
        if terminal {
            if core.creation_pending(creating) {
                return Err(Error::IngressUnavailable);
            }
            match update {
                tl::enums::Update::Encryption(update) => match &update.chat {
                    tl::enums::EncryptedChat::Discarded(chat)
                        if chat.id != 0 && !core.state.chats.contains_key(&chat.id) => {}
                    _ => return Err(Error::IngressUnavailable),
                },
                _ => return Err(Error::IngressUnavailable),
            }
        } else if matches!(
            update,
            tl::enums::Update::Encryption(_) | tl::enums::Update::NewEncryptedMessage(_)
        ) {
            return Err(Error::IngressUnavailable);
        }
        core.mark_row(batch, index, update)
    }
    pub fn fence(&self) -> Result<()> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        core.stopped = true;
        core.proof = None;
        core.issued.clear();
        self.notification.notify_one();
        Ok(())
    }
    pub fn protocol_storage(self: &Arc<Self>) -> Result<super::shared::IngressProtocolStorage> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        core.ready()?;
        if core.storage_claimed {
            return Err(Error::IngressUnavailable);
        }
        core.storage_claimed = true;
        Ok(super::shared::IngressProtocolStorage {
            coordinator: Arc::clone(self),
        })
    }
    pub async fn apply<F: Future>(&self, batch: u64, index: usize, future: F) -> Result<F::Output> {
        let (hash, kind, chat_id) = {
            let core = self.core.lock().map_err(|_| Error::Storage)?;
            let row = core
                .ledger
                .batches
                .iter()
                .find(|row| row.id == batch)
                .ok_or(Error::InvalidState)?;
            let output = row.updates()?;
            let update = &output.0.get(index).ok_or(Error::InvalidState)?.0;
            use sha2::Sha256;
            let (kind, id) = match update {
                tl::enums::Update::NewEncryptedMessage(update) => (
                    application::Kind::Message,
                    match &update.message {
                        tl::enums::EncryptedMessage::Message(message) => message.chat_id,
                        tl::enums::EncryptedMessage::Service(message) => message.chat_id,
                    },
                ),
                tl::enums::Update::Encryption(update) => {
                    (application::Kind::Encryption, update.chat.id())
                }
                _ => (application::Kind::Other, 0),
            };
            (
                <[u8; 32]>::from(Sha256::digest(update.to_bytes())),
                kind,
                id,
            )
        };
        Ok(application::scope(
            application::Application::new(self.owner, batch, index, hash, kind, chat_id),
            future,
        )
        .await)
    }
    /// Reports whether this durable ingress instance has entered a terminal
    /// refusal state and must not accept further guarded queue operations.
    pub fn is_failed(&self) -> bool {
        self.core.lock().map(|core| core.failed).unwrap_or(true)
    }
    /// Mark all unapplied non-secret rows across retained batches and prune
    /// completed batches in a single encrypted persist commit.
    pub(crate) fn sweep_nonsecret_and_prune(&self) -> Result<bool> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.stopped || core.released || core.failed {
            return Err(Error::IngressUnavailable);
        }
        let mut to_mark: BTreeMap<u64, Vec<(usize, [u8; 32])>> = BTreeMap::new();
        let mut has_completed = false;
        for batch in &core.ledger.batches {
            let output = batch.updates()?;
            let count = output.0.len();
            if batch.cursor >= count {
                has_completed = true;
                continue;
            }
            let mut rows = Vec::new();
            for (index, (update, _)) in output.0.into_iter().enumerate() {
                if index < batch.cursor || batch.applied.contains(&index) {
                    continue;
                }
                if is_secret_update(&update) {
                    continue;
                }
                let hash = sha2::Sha256::digest(update.to_bytes()).into();
                rows.push((index, hash));
            }
            if !rows.is_empty() {
                to_mark.insert(batch.id, rows);
            }
        }
        if to_mark.is_empty() && !has_completed {
            return Ok(false);
        }
        let mut ledger = core.ledger.clone();
        for (batch_id, rows) in &to_mark {
            ledger.mark_batch_indices(*batch_id, rows)?;
        }
        ledger.prune_completed()?;
        let state = core.state.clone();
        core.persist(state, ledger)?;
        Ok(true)
    }
    pub fn prune_completed(&self) -> Result<()> {
        let mut core = self.core.lock().map_err(|_| Error::Storage)?;
        if core.stopped || core.released || core.failed {
            return Err(Error::IngressUnavailable);
        }
        let before_len = core.ledger.batches.len();
        let mut ledger = core.ledger.clone();
        ledger.prune_completed()?;
        if ledger.batches.len() == before_len {
            return Ok(());
        }
        let state = core.state.clone();
        core.persist(state, ledger)
    }
}

#[cfg(test)]
#[path = "coordinator_diag_tests.rs"]
mod diag_tests;
