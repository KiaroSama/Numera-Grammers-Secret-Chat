use super::{
    coordinator::DurableIngress,
    requests::{self, Request},
};
use grammers_mtsender::{DurableIngressHook, IngressReceiptKind, IngressRefused};
use grammers_session::updates::{MessageBoxes, UpdateAndPeers};
use grammers_tl_types as tl;
use sha2::Digest;
use std::sync::Arc;

#[cold]
#[inline(never)]
fn warn_empty_secondary_difference(kind: &'static str, before_qts: i32, after_qts: i32) {
    tracing::warn!(
        kind,
        before_qts,
        after_qts,
        "DurableIngress difference returned no encrypted messages"
    );
}

fn refuse(stage: &'static str) -> IngressRefused {
    tracing::warn!(stage, "DurableIngress refused");
    IngressRefused
}

fn error_reason(error: &crate::error::Error) -> &'static str {
    use crate::error::Error;
    match error {
        Error::Paused => "paused",
        Error::Capacity => "capacity",
        Error::Sequence => "sequence",
        Error::InvalidState => "invalid_state",
        Error::Storage => "storage",
        Error::IngressUnavailable => "ingress_unavailable",
        _ => "other",
    }
}

fn refuse_with(
    stage: &'static str,
    kind: &'static str,
    error: &crate::error::Error,
) -> IngressRefused {
    let reason = error_reason(error);
    tracing::warn!(stage, kind, reason, "DurableIngress refused");
    IngressRefused
}

fn is_pristine_zero_state(checkpoint: &[u8]) -> bool {
    let Ok(machine) = MessageBoxes::from_durable_checkpoint(checkpoint) else {
        return false;
    };
    let state = machine.session_state();
    machine.is_empty() && state.pts == 0 && state.qts == 0 && state.date == 0
}

type ReplaySince = (Vec<u64>, Vec<(u64, UpdateAndPeers)>);

impl DurableIngressHook for DurableIngress {
    fn prepare_attachment(&self) -> std::result::Result<(), IngressRefused> {
        let mut core = self
            .core
            .lock()
            .map_err(|_| refuse("prepare_attachment:lock"))?;
        if core.attached || core.stopped || core.released || core.failed {
            return Err(refuse("prepare_attachment:state"));
        }
        let ledger = core
            .attachment
            .take()
            .ok_or_else(|| refuse("prepare_attachment:missing_ledger"))?;
        let state = core.state.clone();
        core.persist(state, ledger)
            .map_err(|_| refuse("prepare_attachment:persist"))?;
        core.attached = true;
        Ok(())
    }
    fn stage_live(
        &self,
        dc_id: i32,
        input: &grammers_session::updates::UpdatesLike,
    ) -> std::result::Result<(), IngressRefused> {
        let mut core = self.core.lock().map_err(|_| refuse("stage_live:lock"))?;
        core.ready().map_err(|_| refuse("stage_live:ready"))?;
        if dc_id != core.backend.binding().dc_id() {
            core.failed = true;
            return Err(refuse("stage_live:dc_mismatch"));
        }
        if super::ledger::is_channel_only_live(input) {
            if core.ledger.paused {
                core.failed = true;
                return Err(refuse_with(
                    "stage_live:channel_paused",
                    "live",
                    &crate::error::Error::Paused,
                ));
            }
            let encoded = grammers_session::updates::durable::encode_live(input).map_err(|_| {
                refuse_with(
                    "stage_live:channel_encode",
                    "live",
                    &crate::error::Error::Capacity,
                )
            })?;
            if encoded.len() > core.limits.batch_bytes {
                core.failed = true;
                return Err(refuse_with(
                    "stage_live:channel_batch_bytes",
                    "live",
                    &crate::error::Error::Capacity,
                ));
            }
            let owned =
                grammers_session::updates::durable::decode_live(&encoded).map_err(|_| {
                    refuse_with(
                        "stage_live:channel_decode",
                        "live",
                        &crate::error::Error::InvalidState,
                    )
                })?;
            if core.volatile_live.len() >= core.limits.records {
                core.volatile_live.pop_front();
            }
            core.volatile_live.push_back(owned);
            self.notification.notify_one();
            return Ok(());
        }
        let mut ledger = core.ledger.clone();
        let state = core.state.clone();
        let result = grammers_session::updates::durable::encode_live(input)
            .map_err(|_| crate::error::Error::Capacity)
            .and_then(|envelope| ledger.stage_live(envelope, &core.limits))
            .and_then(|_| core.persist(state, ledger));
        if result.is_err() {
            core.failed = true;
        }
        self.notification.notify_one();
        result.map_err(|ref error| refuse_with("stage_live:persist", "live", error))
    }
    fn stage_live_batch(
        &self,
        dc_id: i32,
        inputs: &[grammers_session::updates::UpdatesLike],
    ) -> std::result::Result<(), IngressRefused> {
        if inputs.is_empty() {
            return Ok(());
        }
        if inputs.len() == 1 {
            return self.stage_live(dc_id, &inputs[0]);
        }
        let mut core = self
            .core
            .lock()
            .map_err(|_| refuse("stage_live_batch:lock"))?;
        core.ready().map_err(|_| refuse("stage_live_batch:ready"))?;
        if dc_id != core.backend.binding().dc_id() {
            core.failed = true;
            return Err(refuse("stage_live_batch:dc_mismatch"));
        }
        let mut ledger: Option<super::ledger::Ledger> = None;
        let mut volatile_pending = Vec::new();
        for input in inputs {
            if super::ledger::is_channel_only_live(input) {
                if core.ledger.paused {
                    core.failed = true;
                    return Err(refuse_with(
                        "stage_live_batch:channel_paused",
                        "live",
                        &crate::error::Error::Paused,
                    ));
                }
                let encoded =
                    grammers_session::updates::durable::encode_live(input).map_err(|_| {
                        refuse_with(
                            "stage_live_batch:channel_encode",
                            "live",
                            &crate::error::Error::Capacity,
                        )
                    })?;
                if encoded.len() > core.limits.batch_bytes {
                    core.failed = true;
                    return Err(refuse_with(
                        "stage_live_batch:channel_batch_bytes",
                        "live",
                        &crate::error::Error::Capacity,
                    ));
                }
                let owned =
                    grammers_session::updates::durable::decode_live(&encoded).map_err(|_| {
                        refuse_with(
                            "stage_live_batch:channel_decode",
                            "live",
                            &crate::error::Error::InvalidState,
                        )
                    })?;
                volatile_pending.push(owned);
            } else {
                let target = ledger.get_or_insert_with(|| core.ledger.clone());
                let staged = grammers_session::updates::durable::encode_live(input)
                    .map_err(|_| crate::error::Error::Capacity)
                    .and_then(|envelope| target.stage_live(envelope, &core.limits));
                if let Err(ref error) = staged {
                    core.failed = true;
                    return Err(refuse_with("stage_live_batch:stage", "live", error));
                }
            }
        }
        if let Some(updated) = ledger {
            let state = core.state.clone();
            if let Err(ref error) = core.persist(state, updated) {
                core.failed = true;
                return Err(refuse_with("stage_live_batch:persist", "live", error));
            }
        }
        for owned in volatile_pending {
            if core.volatile_live.len() >= core.limits.records {
                core.volatile_live.pop_front();
            }
            core.volatile_live.push_back(owned);
        }
        self.notification.notify_one();
        Ok(())
    }
    fn peek_first_live(
        &self,
    ) -> std::result::Result<Option<grammers_session::updates::UpdatesLike>, IngressRefused> {
        let mut core = self
            .core
            .lock()
            .map_err(|_| refuse("peek_first_live:lock"))?;
        core.ready().map_err(|_| refuse("peek_first_live:ready"))?;
        if let Some(item) = core
            .ledger
            .peek_first_live()
            .map_err(|_| refuse("peek_first_live:decode"))?
        {
            return Ok(Some(item));
        }
        Ok(core.volatile_live.pop_front())
    }
    fn pending_live(
        &self,
    ) -> std::result::Result<Vec<grammers_session::updates::UpdatesLike>, IngressRefused> {
        let mut core = self.core.lock().map_err(|_| refuse("pending_live:lock"))?;
        core.ready().map_err(|_| refuse("pending_live:ready"))?;
        let mut pending = core
            .ledger
            .pending_live()
            .map_err(|_| refuse("pending_live:decode"))?;
        if pending.is_empty()
            && let Some(item) = core.volatile_live.pop_front()
        {
            pending.push(item);
        }
        Ok(pending)
    }
    fn receipt_notification(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.notification)
    }
    fn restore(&self) -> std::result::Result<Vec<u8>, IngressRefused> {
        self.checkpoint().map_err(|_| refuse("restore:checkpoint"))
    }
    fn replay(&self) -> std::result::Result<Vec<(u64, UpdateAndPeers)>, IngressRefused> {
        let mut core = self.core.lock().map_err(|_| refuse("replay:lock"))?;
        core.ready().map_err(|_| refuse("replay:ready"))?;
        let mut replayed = core
            .ledger
            .batches
            .iter()
            .map(|batch| {
                let mut output = batch.updates().map_err(|_| refuse("replay:decode"))?;
                let mut index = 0;
                output.0.retain(|_| {
                    let retain = !batch.applied.contains(&index);
                    index += 1;
                    retain
                });
                Ok((batch.id, output))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        replayed.extend(core.volatile_replay.drain(..));
        Ok(replayed)
    }
    fn replay_since(
        &self,
        seen: &std::collections::BTreeSet<u64>,
    ) -> std::result::Result<ReplaySince, IngressRefused> {
        let mut core = self.core.lock().map_err(|_| refuse("replay_since:lock"))?;
        core.ready().map_err(|_| refuse("replay_since:ready"))?;
        let mut held = Vec::with_capacity(core.ledger.batches.len() + core.volatile_replay.len());
        let mut unseen = Vec::new();
        for batch in &core.ledger.batches {
            held.push(batch.id);
            if !seen.contains(&batch.id) {
                let mut output = batch.updates().map_err(|_| refuse("replay_since:decode"))?;
                let mut index = 0;
                output.0.retain(|_| {
                    let retain = !batch.applied.contains(&index);
                    index += 1;
                    retain
                });
                unseen.push((batch.id, output));
            }
        }
        for (id, output) in core.volatile_replay.drain(..) {
            held.push(id);
            if !seen.contains(&id) {
                unseen.push((id, output));
            }
        }
        Ok((held, unseen))
    }
    fn commit(
        &self,
        before: &[u8],
        after: &[u8],
        kind: IngressReceiptKind,
        envelope: &[u8],
        output: &UpdateAndPeers,
    ) -> std::result::Result<Option<u64>, IngressRefused> {
        let mut core = self.core.lock().map_err(|_| refuse("commit:lock"))?;
        let result = core.capture(before, after, kind, envelope, &[], output);
        if result.is_ok() && kind != IngressReceiptKind::Machine {
            self.notification.notify_one();
        }
        if result.is_err() {
            core.failed = true;
        }
        result.map_err(|ref error| refuse_with("commit:capture", "commit", error))
    }
    fn try_pass_through(
        &self,
        _dc_id: i32,
        body: &[u8],
    ) -> Option<std::result::Result<(), IngressRefused>> {
        match requests::inspect(body) {
            Ok(Request::Other) => {
                let core = match self.core.lock() {
                    Ok(core) => core,
                    Err(_) => return Some(Err(refuse("pass_through:lock"))),
                };
                match core.ready() {
                    Ok(()) => Some(Ok(())),
                    Err(_) => Some(Err(refuse("pass_through:ready"))),
                }
            }
            _ => None,
        }
    }
    fn guard_request(&self, dc_id: i32, body: &[u8]) -> std::result::Result<u64, IngressRefused> {
        let mut core = self.core.lock().map_err(|_| refuse("guard_request:lock"))?;
        core.ready().map_err(|_| refuse("guard_request:ready"))?;
        let request = requests::inspect(body).map_err(|_| refuse("guard_request:inspect"))?;
        if let Request::Ping(nonce) = request
            && core.proof.is_some_and(|proof| proof.0 == nonce)
        {
            core.proof = Some((nonce, true));
        }
        let frontier = match request {
            Request::Difference(ref request) => Some(request.qts),
            Request::Queue(qts) => Some(qts),
            Request::Channel(_) => {
                if !core.verified {
                    return Err(refuse("guard_request:channel_unverified"));
                }
                if dc_id != core.backend.binding().dc_id() {
                    return Err(refuse("guard_request:channel_dc"));
                }
                core.ledger
                    .check_budget(&core.limits)
                    .map_err(|_| refuse("guard_request:budget"))?;
                None
            }
            Request::State => {
                if !core.verified
                    || dc_id != core.backend.binding().dc_id()
                    || !core.ledger.batches.is_empty()
                    || core.ledger.has_inputs()
                    || !core.ledger.checkpoint().is_ok_and(is_pristine_zero_state)
                {
                    return Err(refuse("guard_request:state_non_empty"));
                }
                None
            }
            _ => None,
        };
        if frontier.is_some() {
            core.ledger
                .check_budget(&core.limits)
                .map_err(|_| refuse("guard_request:budget"))?;
        }
        if let Some(qts) = frontier
            && (!core.verified
                || dc_id != core.backend.binding().dc_id()
                || qts < 0
                || qts
                    > core
                        .ledger
                        .frontier()
                        .map_err(|_| refuse("guard_request:frontier"))?)
        {
            return Err(refuse("guard_request:frontier_fence"));
        }
        if core.issued.len() >= 64 {
            return Err(refuse("guard_request:too_many_permits"));
        }
        let permit = core.next_permit;
        core.next_permit = permit
            .checked_add(1)
            .ok_or_else(|| refuse("guard_request:permit_overflow"))?;
        core.issued
            .insert(permit, (dc_id, sha2::Sha256::digest(body).into()));
        Ok(permit)
    }
    fn guard_result(
        &self,
        permit: u64,
        dc_id: i32,
        request: &[u8],
        response: &[u8],
    ) -> std::result::Result<(), IngressRefused> {
        if permit == 0 {
            return Err(refuse("guard_result:zero_permit"));
        }
        let mut core = self.core.lock().map_err(|_| refuse("guard_result:lock"))?;
        core.ready().map_err(|_| refuse("guard_result:ready"))?;
        if core.issued.remove(&permit) != Some((dc_id, sha2::Sha256::digest(request).into())) {
            return Err(refuse("guard_result:permit_mismatch"));
        }
        let request_kind =
            requests::inspect(request).map_err(|_| refuse("guard_result:inspect"))?;
        let (before, mut machine) = match request_kind {
            Request::State | Request::Difference(_) | Request::Channel(_) => {
                let before = core
                    .ledger
                    .checkpoint()
                    .map_err(|_| refuse("guard_result:checkpoint"))?
                    .to_vec();
                let machine = MessageBoxes::from_durable_checkpoint(&before)
                    .map_err(|_| refuse("guard_result:decode_before"))?;
                (before, machine)
            }
            _ => return Ok(()),
        };
        let req_label = match &request_kind {
            Request::Difference(_) => "difference",
            Request::Channel(_) => "channel",
            _ => "other",
        };
        let before_qts = machine.session_state().qts;
        let mut diff_meta = None;
        let (kind, output) = match request_kind {
            Request::State => {
                if !core.verified
                    || dc_id != core.backend.binding().dc_id()
                    || !core.ledger.batches.is_empty()
                    || core.ledger.has_inputs()
                    || !is_pristine_zero_state(&before)
                {
                    return Err(refuse("guard_result:state_non_empty"));
                }
                let tl::enums::updates::State::State(state) =
                    requests::decode::<tl::enums::updates::State>(response)
                        .map_err(|_| refuse("guard_result:decode_state"))?;
                if state.pts < 0 || state.qts < 0 || state.date < 0 || state.seq < 0 {
                    core.failed = true;
                    return Err(refuse("guard_result:invalid_state_counters"));
                }
                machine.set_state(state);
                let after = machine
                    .durable_checkpoint()
                    .map_err(|_| refuse("guard_result:encode_state"))?;
                let mut ledger = core.ledger.clone();
                ledger
                    .bootstrap_state(after, &core.limits)
                    .map_err(|_| refuse("guard_result:bootstrap_state"))?;
                let store_state = core.state.clone();
                core.persist(store_state, ledger)
                    .map_err(|_| refuse("guard_result:persist_state"))?;
                self.notification.notify_one();
                return Ok(());
            }
            Request::Difference(request) => {
                if request.qts != machine.session_state().qts
                    || request.pts != machine.session_state().pts
                {
                    return Err(refuse("guard_result:difference_cursor_mismatch"));
                }
                let response = requests::decode::<tl::enums::updates::Difference>(response)
                    .map_err(|_| refuse("guard_result:decode_difference"))?;
                match &response {
                    tl::enums::updates::Difference::Difference(diff) => {
                        let tl::enums::updates::State::State(state) = &diff.state;
                        if state.pts < 0 || state.qts < 0 || state.date < 0 || state.seq < 0 {
                            core.failed = true;
                            return Err(refuse("guard_result:difference_negative_state"));
                        }
                        diff_meta = Some((
                            false,
                            state.qts,
                            diff.new_encrypted_messages.len(),
                            diff.other_updates.len(),
                        ));
                    }
                    tl::enums::updates::Difference::Slice(diff) => {
                        let tl::enums::updates::State::State(state) = &diff.intermediate_state;
                        if state.pts < 0 || state.qts < 0 || state.date < 0 || state.seq < 0 {
                            core.failed = true;
                            return Err(refuse("guard_result:difference_negative_state"));
                        }
                        diff_meta = Some((
                            true,
                            state.qts,
                            diff.new_encrypted_messages.len(),
                            diff.other_updates.len(),
                        ));
                    }
                    tl::enums::updates::Difference::TooLong(diff)
                        if diff.pts < 0 || diff.pts < machine.session_state().pts =>
                    {
                        core.failed = true;
                        return Err(refuse("guard_result:difference_too_long_regression"));
                    }
                    _ => {}
                }
                let before_has_secondary =
                    machine.has_secondary_gap() || machine.getting_diff_secondary();
                let empty_diff_kind = match &response {
                    tl::enums::updates::Difference::Empty(_) => Some("empty"),
                    tl::enums::updates::Difference::TooLong(_) => Some("too_long"),
                    _ => None,
                };
                machine
                    .begin_durable_difference(None)
                    .map_err(|_| refuse("guard_result:begin_difference"))?;
                let output = machine.apply_difference(response);
                if before_has_secondary && let Some(diff_kind) = empty_diff_kind {
                    warn_empty_secondary_difference(
                        diff_kind,
                        before_qts,
                        machine.session_state().qts,
                    );
                }
                if let Some((is_slice, state_qts, encrypted_count, other_updates_count)) = diff_meta
                    && state_qts < before_qts
                {
                    tracing::info!(
                        is_slice,
                        before_qts,
                        state_qts,
                        after_qts = machine.session_state().qts,
                        encrypted_count,
                        other_updates_count,
                        "DurableIngress preserved monotonic qts across difference"
                    );
                }
                (IngressReceiptKind::Difference, output)
            }
            Request::Channel(request) => {
                if !core.verified {
                    return Err(refuse("guard_result:channel_unverified"));
                }
                if dc_id != core.backend.binding().dc_id() {
                    return Err(refuse("guard_result:channel_dc"));
                }
                let tl::enums::InputChannel::Channel(channel) = request.channel else {
                    return Err(refuse("guard_result:channel_input"));
                };
                machine
                    .begin_durable_difference(Some((channel.channel_id, request.pts)))
                    .map_err(|_| refuse("guard_result:begin_channel_difference"))?;
                let response = requests::decode::<tl::enums::updates::ChannelDifference>(response)
                    .map_err(|_| refuse("guard_result:decode_channel_difference"))?;
                (
                    IngressReceiptKind::ChannelDifference,
                    machine.apply_channel_difference(response),
                )
            }
            _ => return Ok(()),
        };
        let after = machine
            .durable_checkpoint()
            .map_err(|_| refuse("guard_result:encode_after"))?;
        let result = core.capture(&before, &after, kind, response, request, &output);
        if result.is_ok() {
            self.notification.notify_one();
        }
        if result.is_err() {
            core.failed = true;
        }
        result
            .map(|_| ())
            .map_err(|ref error| refuse_with("guard_result:capture", req_label, error))
    }
    fn cancel_request(&self, permit: u64) {
        if let Ok(mut core) = self.core.lock() {
            core.issued.remove(&permit);
        }
    }
}
