// Copyright 2020 - developers of the `grammers` project.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use grammers_session::storages::ErasedSession;
use grammers_session::types::{PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::updates::{
    MessageBoxes, PrematureEndReason, State, UpdateAndPeers, UpdatesLike,
};
use grammers_tl_types::{self as tl, Deserializable, Serializable};
use tokio::sync::mpsc;
use tokio::time::timeout_at;
use tracing::{info, trace, warn};

use crate::durable_ingress::DurableWorker;
use crate::{IngressReceiptKind, IngressRefused};
use crate::{InvocationError, SenderPoolHandle, UpdatesConfiguration};

// See https://core.telegram.org/method/updates.getChannelDifference.
const BOT_CHANNEL_DIFF_LIMIT: i32 = 100000;
const USER_CHANNEL_DIFF_LIMIT: i32 = 100;

pub struct UpdatesReceiver {
    durable: Option<DurableWorker>,
    seen_receipts: BTreeSet<u64>,
    handle: SenderPoolHandle,
    session: Arc<ErasedSession>,
    message_box: MessageBoxes,
    updates: mpsc::Receiver<UpdatesLike>,
    buffer: VecDeque<UpdateAndPeers>,
    should_get_state: bool,
    should_catch_up: bool,
    self_is_bot: Option<bool>,
}

async fn prepare_channel_difference(
    mut request: tl::functions::updates::GetChannelDifference,
    session: Arc<ErasedSession>,
    self_is_bot: &mut Option<bool>,
) -> Result<
    Option<tl::functions::updates::GetChannelDifference>,
    Box<dyn std::error::Error + Send + Sync>,
> {
    let id = match &request.channel {
        tl::enums::InputChannel::Channel(channel) => PeerId::channel_unchecked(channel.channel_id),
        _ => unreachable!(),
    };

    if let Some(PeerInfo::Channel {
        id,
        auth: Some(auth),
        ..
    }) = session.peer(id).await?
    {
        request.channel = tl::enums::InputChannel::Channel(tl::types::InputChannel {
            channel_id: id,
            access_hash: auth.hash(),
        });
        let is_bot = match *self_is_bot {
            Some(cached) => cached,
            None => match session.peer(PeerId::self_user()).await? {
                Some(PeerInfo::User { bot, .. }) => {
                    let v = bot.unwrap_or(false);
                    *self_is_bot = Some(v);
                    v
                }
                _ => false,
            },
        };
        request.limit = if is_bot {
            BOT_CHANNEL_DIFF_LIMIT
        } else {
            USER_CHANNEL_DIFF_LIMIT
        };
        trace!("requesting channel difference");
        Ok(Some(request))
    } else {
        warn!(
            channel_id = ?id,
            "cannot getChannelDifference as we're missing its hash",
        );
        Ok(None)
    }
}

fn requested_channel_id(channel: &tl::enums::InputChannel) -> Result<i64, IngressRefused> {
    match channel {
        tl::enums::InputChannel::Channel(channel) => Ok(channel.channel_id),
        tl::enums::InputChannel::FromMessage(channel) => Ok(channel.channel_id),
        _ => Err(IngressRefused),
    }
}

impl UpdatesReceiver {
    pub async fn create(
        handle: SenderPoolHandle,
        session: Arc<ErasedSession>,
        updates: mpsc::Receiver<UpdatesLike>,
        configuration: UpdatesConfiguration,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let durable = handle.durable_worker()?;
        let (checkpoint, replay) = match &durable {
            Some(worker) => {
                let (checkpoint, replay) = worker
                    .run(|hook| Ok((hook.restore()?, hook.replay()?)))
                    .await?;
                (Some(checkpoint), replay)
            }
            None => (None, Vec::new()),
        };
        let mut seen_receipts = BTreeSet::new();
        let buffer = replay
            .into_iter()
            .map(|(id, output)| {
                seen_receipts.insert(id);
                output
            })
            .collect();
        let message_box = if let Some(checkpoint) = &checkpoint {
            MessageBoxes::from_durable_checkpoint(checkpoint)?
        } else if configuration.catch_up {
            MessageBoxes::load(session.updates_state().await?)
        } else {
            // If the user doesn't want to bother with catching up on previous update, start with
            // pristine state instead.
            MessageBoxes::new()
        };
        // Don't bother getting pristine update state if we're not logged in.
        let should_get_state = message_box.is_empty()
            && message_box.session_state().date == 0
            && session.peer(PeerId::self_user()).await?.is_some();
        let initial_state = message_box.session_state();
        let should_catch_up = durable.is_some()
            && configuration.catch_up
            && !should_get_state
            && (initial_state.pts > 0 || initial_state.qts > 0);
        handle.claim_durable_receiver(durable.is_some())?;

        Ok(UpdatesReceiver {
            durable,
            seen_receipts,
            handle,
            session,
            message_box,
            updates,
            buffer,
            should_get_state,
            should_catch_up,
            self_is_bot: None,
        })
    }

    /// Pops an updates from the queue, waiting for an updates to arrive first if the queue is empty.
    pub async fn next(
        &mut self,
    ) -> Result<
        (
            Vec<(tl::enums::Update, State)>,
            Vec<tl::enums::User>,
            Vec<tl::enums::Chat>,
        ),
        InvocationError,
    > {
        let session = self.session.clone();

        if self.should_get_state {
            self.should_get_state = false;
            match self.invoke(&tl::functions::updates::GetState {}).await {
                Ok(tl::enums::updates::State::State(state)) => {
                    session
                        .clone()
                        .set_update_state(UpdateState::All(UpdatesState {
                            pts: state.pts,
                            qts: state.qts,
                            date: state.date,
                            seq: state.seq,
                            channels: Vec::new(),
                        }))
                        .await?;
                    if self.durable.is_some() {
                        self.refresh_durable().await?;
                    } else {
                        self.message_box.set_state(state);
                    }
                }
                Err(_err) => {
                    // The account may no longer actually be logged in, or it can rarely fail.
                    // `message_box` will try to correct its state as updates arrive.
                }
            }
        }

        if self.should_catch_up {
            self.begin_account_difference().await?;
            self.should_catch_up = false;
        }

        loop {
            if self.buffer.is_empty() && Box::pin(self.drain_one_pending_live()).await? {
                continue;
            }
            let (deadline, get_diff, get_channel_diff) = {
                if let Some(update) = self.buffer.pop_front() {
                    return Ok(update);
                }
                (
                    self.check_deadlines().await?, // persist difference ownership before using its request
                    self.message_box.get_difference(),
                    match self.message_box.get_channel_difference() {
                        Some(gd) => {
                            let channel_id = requested_channel_id(&gd.channel)?;
                            match prepare_channel_difference(
                                gd,
                                session.clone(),
                                &mut self.self_is_bot,
                            )
                            .await?
                            {
                                Some(request) => Some(request),
                                None => {
                                    self.end_channel_difference(
                                        channel_id,
                                        PrematureEndReason::Banned,
                                    )
                                    .await?;
                                    None
                                }
                            }
                        }
                        None => None,
                    },
                )
            };
            if !self.buffer.is_empty() {
                continue;
            }

            if let Some(request) = get_diff {
                // Account-wide `updates.getDifference` carries `Key::Secondary` (`qts`,
                // encrypted secret-chat updates), and `DurableIngress` forbids
                // `updates.getState` resets on non-pristine checkpoints. Keep
                // `PERSISTENT_TIMESTAMP_EMPTY` / `PERSISTENT_TIMESTAMP_INVALID`
                // fail-closed here so encrypted updates cannot be silently lost;
                // `InvocationPermit::drop` cancels the permit cleanly without
                // faulting custody or mutating the checkpoint.
                let response = self.invoke(&request).await?;
                if self.durable.is_some() {
                    self.refresh_durable().await?;
                    continue;
                }
                let envelope = response.to_bytes();
                self.transition(IngressReceiptKind::Difference, envelope, move |machine| {
                    ((), Some(machine.apply_difference(response)))
                })
                .await?;
                continue;
            }

            if get_channel_diff.is_some() {
                if Box::pin(self.drain_one_pending_live()).await? {
                    continue;
                }
                match self.updates.try_recv() {
                    Ok(updates) => {
                        Box::pin(self.process_socket_updates(updates)).await?;
                        continue;
                    }
                    Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                        break Err(InvocationError::Dropped("updates channel was closed"));
                    }
                    Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {}
                }
            }

            if let Some(request) = get_channel_diff {
                let channel_id = requested_channel_id(&request.channel)?;
                let maybe_response = self.invoke(&request).await;

                let response = match maybe_response {
                    Ok(r) => r,
                    Err(e) if e.is("PERSISTENT_TIMESTAMP_OUTDATED") => {
                        // According to Telegram's docs:
                        // "Channel internal replication issues, try again later (treat this like an RPC_CALL_FAIL)."
                        // We can treat this as "empty difference" and not update the local pts.
                        // Then this same call will be retried when another gap is detected or timeout expires.
                        //
                        // Another option would be to literally treat this like an RPC_CALL_FAIL and retry after a few
                        // seconds, but if Telegram is having issues it's probably best to wait for it to send another
                        // update (hinting it may be okay now) and retry then.
                        //
                        // This is a bit hacky because MessageBox doesn't really have a way to "not update" the pts.
                        // Instead we manually extract the previously-known pts and use that.
                        warn!(
                            "Getting difference for channel updates caused PersistentTimestampOutdated; ending getting difference prematurely until server issues are resolved"
                        );
                        {
                            self.end_channel_difference(
                                channel_id,
                                PrematureEndReason::TemporaryServerIssues,
                            )
                            .await?;
                        }
                        continue;
                    }
                    Err(e)
                        if e.is("PERSISTENT_TIMESTAMP_EMPTY")
                            || e.is("PERSISTENT_TIMESTAMP_INVALID") =>
                    {
                        // An empty or invalid channel pts will fail on every retry with
                        // the same cursor; drop the stale channel entry so account updates
                        // continue without spinning, and let future live updates re-seed it.
                        warn!(
                            rpc_error = match &e {
                                InvocationError::Rpc(rpc) => rpc.name.as_str(),
                                _ => "PERSISTENT_TIMESTAMP",
                            },
                            "Channel difference cursor rejected by Telegram; dropping stale channel cursor"
                        );
                        self.end_channel_difference(channel_id, PrematureEndReason::Banned)
                            .await?;
                        continue;
                    }
                    Err(e)
                        if e.is("CHANNEL_PRIVATE")
                            || e.is("CHANNEL_INVALID")
                            || e.is("CHANNEL_PUBLIC_GROUP_NA") =>
                    {
                        info!(
                            rpc_error = match &e {
                                InvocationError::Rpc(rpc) => rpc.name.as_str(),
                                _ => "CHANNEL_UNAVAILABLE",
                            },
                            "Channel is inaccessible for channel difference; dropping channel cursor"
                        );
                        self.end_channel_difference(channel_id, PrematureEndReason::Banned)
                            .await?;
                        continue;
                    }
                    Err(InvocationError::Rpc(rpc_error)) if rpc_error.code == 500 => {
                        warn!("Telegram reported an internal channel-difference error");
                        {
                            self.end_channel_difference(
                                channel_id,
                                PrematureEndReason::TemporaryServerIssues,
                            )
                            .await?;
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if self.durable.is_some() {
                    self.refresh_durable().await?;
                    continue;
                }

                let envelope = response.to_bytes();
                self.transition(
                    IngressReceiptKind::ChannelDifference,
                    envelope,
                    move |machine| ((), Some(machine.apply_channel_difference(response))),
                )
                .await?;
                continue;
            }

            let received = if let Some(hook) = &self.durable {
                let notification = hook.hook.receipt_notification();
                tokio::select! {
                    biased;
                    _=notification.notified()=>{self.refresh_durable().await?;continue;},
                    received=timeout_at(deadline.into(),self.updates.recv())=>received,
                }
            } else {
                timeout_at(deadline.into(), self.updates.recv()).await
            };
            match received {
                Ok(Some(updates)) => self.process_socket_updates(updates).await?,
                Ok(None) => break Err(InvocationError::Dropped("updates channel was closed")),
                Err(_) => {}
            }
        }
    }

    /// Synchronize the updates state to the session.
    ///
    /// This is **not** automatically done on drop.
    pub async fn sync_update_state(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let state = if let Some(worker) = &self.durable {
            worker
                .run(|hook| {
                    let checkpoint = hook.restore()?;
                    Ok(MessageBoxes::from_durable_checkpoint(&checkpoint)
                        .map_err(|_| IngressRefused)?
                        .session_state())
                })
                .await?
        } else {
            if !self.buffer.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "cannot synchronize while received updates remain buffered",
                )
                .into());
            }
            if self.message_box.is_empty() {
                return Ok(());
            }
            self.message_box.session_state()
        };
        self.session
            .clone()
            .set_update_state(UpdateState::All(state))
            .await?;
        Ok(())
    }

    async fn invoke<R: tl::RemoteCall>(&self, request: &R) -> Result<R::Return, InvocationError> {
        let dc_id = self.session.clone().home_dc_id()?;
        self.handle
            .do_invoke_in_dc(dc_id, request.to_bytes())
            .await
            .and_then(|body| R::Return::from_bytes(&body).map_err(|e| e.into()))
    }

    async fn drain_one_pending_live(&mut self) -> Result<bool, InvocationError> {
        let Some(hook) = &self.durable else {
            return Ok(false);
        };
        if let Some(input) = hook.run(|hook| hook.peek_first_live()).await? {
            Box::pin(self.process_staged_updates(input)).await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn process_socket_updates(
        &mut self,
        updates: UpdatesLike,
    ) -> Result<(), InvocationError> {
        if let Some(worker) = &self.durable {
            let dc_id = self.session.home_dc_id()?;
            worker
                .run(move |hook| hook.stage_live(dc_id, &updates))
                .await?;
            return Ok(());
        }
        self.process_staged_updates(updates).await
    }
    async fn process_staged_updates(
        &mut self,
        updates: UpdatesLike,
    ) -> Result<(), InvocationError> {
        let envelope = if self.durable.is_some() {
            grammers_session::updates::durable::encode_live(&updates).map_err(|_| IngressRefused)?
        } else {
            Vec::new()
        };
        self.transition(IngressReceiptKind::Live, envelope, move |machine| {
            ((), machine.process_updates(updates).ok())
        })
        .await
    }
    async fn check_deadlines(&mut self) -> Result<std::time::Instant, InvocationError> {
        self.transition(IngressReceiptKind::Machine, Vec::new(), |machine| {
            (machine.check_deadlines(), None)
        })
        .await
    }
    async fn begin_account_difference(&mut self) -> Result<(), InvocationError> {
        self.transition(IngressReceiptKind::Machine, Vec::new(), |machine| {
            let state = machine.session_state();
            if state.pts > 0 || state.qts > 0 {
                let _ = machine.begin_durable_difference(None);
            }
            ((), None)
        })
        .await
    }
    async fn end_channel_difference(
        &mut self,
        channel_id: i64,
        reason: PrematureEndReason,
    ) -> Result<(), InvocationError> {
        self.transition(IngressReceiptKind::Machine, Vec::new(), move |machine| {
            machine.end_channel_difference_for(channel_id, reason);
            ((), None)
        })
        .await
    }
    async fn transition<T: Send + 'static>(
        &mut self,
        kind: IngressReceiptKind,
        envelope: Vec<u8>,
        transform: impl FnOnce(&mut MessageBoxes) -> (T, Option<UpdateAndPeers>) + Send + 'static,
    ) -> Result<T, InvocationError> {
        self.refresh_durable().await?;
        let (result, output) = if let Some(worker) = &self.durable {
            // One worker permit covers the entire read/apply/commit operation.
            // Caller-issued differences cannot replace its checkpoint midway.
            let (result, staged, receipt, output) = worker
                .run(move |hook| {
                    let before = hook.restore()?;
                    let mut staged = MessageBoxes::from_durable_checkpoint(&before)
                        .map_err(|_| IngressRefused)?;
                    let (result, output) = transform(&mut staged);
                    let after = staged.durable_checkpoint().map_err(|_| IngressRefused)?;
                    let receipt = hook.commit(
                        &before,
                        &after,
                        kind,
                        &envelope,
                        output
                            .as_ref()
                            .unwrap_or(&(Vec::new(), Vec::new(), Vec::new())),
                    )?;
                    Ok((result, staged, receipt, output))
                })
                .await?;
            if let Some(id) = receipt {
                self.seen_receipts.insert(id);
            }
            self.message_box = staged;
            (result, output)
        } else {
            transform(&mut self.message_box)
        };
        if let Some((updates, users, chats)) = output {
            self.extend_update_queue(updates, users, chats);
        }
        Ok(result)
    }
    async fn refresh_durable(&mut self) -> Result<(), InvocationError> {
        if let Some(worker) = &self.durable {
            let seen = self.seen_receipts.clone();
            let (checkpoint, held_ids, pending) = worker
                .run(move |hook| {
                    let checkpoint = hook.restore()?;
                    let (held_ids, unseen) = hook.replay_since(&seen)?;
                    Ok((checkpoint, held_ids, unseen))
                })
                .await?;
            let staged =
                MessageBoxes::from_durable_checkpoint(&checkpoint).map_err(|_| IngressRefused)?;
            let held = held_ids.into_iter().collect::<BTreeSet<_>>();
            self.seen_receipts.retain(|id| held.contains(id));
            for (id, output) in pending {
                if self.seen_receipts.insert(id) {
                    self.buffer.push_back(output);
                }
            }
            self.message_box = staged;
        }
        Ok(())
    }

    fn extend_update_queue(
        &mut self,
        updates: Vec<(tl::enums::Update, State)>,
        users: Vec<tl::enums::User>,
        chats: Vec<tl::enums::Chat>,
    ) {
        self.buffer.push_back((updates, users, chats));
    }
}
impl Drop for UpdatesReceiver {
    fn drop(&mut self) {
        self.handle.release_durable_receiver();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RpcError, SenderPool};
    use grammers_session::{
        Session,
        storages::MemorySession,
        types::{ChannelState, PeerAuth, PeerInfo, UpdateState, UpdatesState},
    };
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    };
    use std::time::Duration;
    use tokio::sync::Notify;

    struct TestHook {
        checkpoint: Mutex<Vec<u8>>,
        pending: Mutex<Vec<UpdatesLike>>,
        replayed: Mutex<Vec<(u64, UpdateAndPeers)>>,
        next_receipt: AtomicU64,
        notify: Arc<Notify>,
        active_permits: Arc<AtomicUsize>,
        cancelled_permits: Arc<AtomicUsize>,
    }

    impl TestHook {
        fn new(
            checkpoint: Vec<u8>,
            active_permits: Arc<AtomicUsize>,
            cancelled_permits: Arc<AtomicUsize>,
        ) -> Self {
            Self {
                checkpoint: Mutex::new(checkpoint),
                pending: Mutex::new(Vec::new()),
                replayed: Mutex::new(Vec::new()),
                next_receipt: AtomicU64::new(1),
                notify: Arc::new(Notify::new()),
                active_permits,
                cancelled_permits,
            }
        }
    }

    impl crate::DurableIngressHook for TestHook {
        fn stage_live(&self, _dc_id: i32, input: &UpdatesLike) -> Result<(), IngressRefused> {
            let raw = grammers_session::updates::durable::encode_live(input)
                .map_err(|_| IngressRefused)?;
            let decoded = grammers_session::updates::durable::decode_live(&raw)
                .map_err(|_| IngressRefused)?;
            self.pending.lock().unwrap().push(decoded);
            self.notify.notify_one();
            Ok(())
        }
        fn pending_live(&self) -> Result<Vec<UpdatesLike>, IngressRefused> {
            Ok(std::mem::take(&mut *self.pending.lock().unwrap()))
        }
        fn receipt_notification(&self) -> Arc<Notify> {
            Arc::clone(&self.notify)
        }
        fn restore(&self) -> Result<Vec<u8>, IngressRefused> {
            Ok(self.checkpoint.lock().unwrap().clone())
        }
        fn replay(&self) -> Result<Vec<(u64, UpdateAndPeers)>, IngressRefused> {
            Ok(self.replayed.lock().unwrap().clone())
        }
        fn commit(
            &self,
            before: &[u8],
            after: &[u8],
            _kind: IngressReceiptKind,
            _envelope: &[u8],
            _output: &UpdateAndPeers,
        ) -> Result<Option<u64>, IngressRefused> {
            let mut guard = self.checkpoint.lock().unwrap();
            if guard.as_slice() != before {
                return Err(IngressRefused);
            }
            *guard = after.to_vec();
            Ok(None)
        }
        fn guard_request(&self, _dc_id: i32, _body: &[u8]) -> Result<u64, IngressRefused> {
            self.active_permits.fetch_add(1, Ordering::AcqRel);
            Ok(1)
        }
        fn guard_result(
            &self,
            _permit: u64,
            _dc_id: i32,
            request: &[u8],
            response: &[u8],
        ) -> Result<(), IngressRefused> {
            self.active_permits.fetch_sub(1, Ordering::AcqRel);
            let id = u32::from_le_bytes(request[..4].try_into().map_err(|_| IngressRefused)?);
            if id == <tl::functions::updates::GetState as tl::Identifiable>::CONSTRUCTOR_ID {
                let tl::enums::updates::State::State(state) =
                    tl::enums::updates::State::from_bytes(response).map_err(|_| IngressRefused)?;
                let mut guard = self.checkpoint.lock().unwrap();
                let mut machine =
                    MessageBoxes::from_durable_checkpoint(&guard).map_err(|_| IngressRefused)?;
                machine.set_state(state);
                *guard = machine.durable_checkpoint().map_err(|_| IngressRefused)?;
                self.notify.notify_one();
            } else if id
                == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID
            {
                let diff = tl::enums::updates::Difference::from_bytes(response)
                    .map_err(|_| IngressRefused)?;
                let mut guard = self.checkpoint.lock().unwrap();
                let mut machine =
                    MessageBoxes::from_durable_checkpoint(&guard).map_err(|_| IngressRefused)?;
                machine
                    .begin_durable_difference(None)
                    .map_err(|_| IngressRefused)?;
                let output = machine.apply_difference(diff);
                if !output.0.is_empty() {
                    let id = self.next_receipt.fetch_add(1, Ordering::AcqRel);
                    self.replayed.lock().unwrap().push((id, output));
                }
                *guard = machine.durable_checkpoint().map_err(|_| IngressRefused)?;
                self.notify.notify_one();
            }
            Ok(())
        }
        fn cancel_request(&self, _permit: u64) {
            self.active_permits.fetch_sub(1, Ordering::AcqRel);
            self.cancelled_permits.fetch_add(1, Ordering::AcqRel);
        }
    }

    async fn build_session(channel_pts: i32) -> Arc<MemorySession> {
        let session = Arc::new(MemorySession::default());
        session.set_home_dc_id(2).await.unwrap();
        session
            .cache_peer(PeerInfo::User {
                id: 7,
                auth: Some(PeerAuth::from_hash(11)),
                bot: Some(false),
                is_self: Some(true),
            })
            .await
            .unwrap();
        session
            .cache_peer(PeerInfo::Channel {
                id: 43,
                auth: Some(PeerAuth::from_hash(99)),
                kind: None,
            })
            .await
            .unwrap();
        session
            .set_update_state(UpdateState::All(UpdatesState {
                pts: 10,
                qts: 40,
                date: 123,
                seq: 1,
                channels: vec![ChannelState {
                    id: 43,
                    pts: channel_pts,
                }],
            }))
            .await
            .unwrap();
        session
    }

    fn encrypted_update(qts: i32, seq: i32) -> UpdatesLike {
        UpdatesLike::Updates(
            tl::types::Updates {
                updates: vec![
                    tl::types::UpdateNewEncryptedMessage {
                        message: tl::types::EncryptedMessageService {
                            random_id: qts as i64,
                            chat_id: 7,
                            date: 124,
                            bytes: vec![qts as u8],
                        }
                        .into(),
                        qts,
                    }
                    .into(),
                ],
                users: vec![],
                chats: vec![],
                date: 124,
                seq,
            }
            .into(),
        )
    }

    fn empty_diff_bytes() -> Vec<u8> {
        let diff: tl::enums::updates::Difference =
            tl::types::updates::DifferenceEmpty { date: 123, seq: 1 }.into();
        diff.to_bytes()
    }

    fn rpc_err(code: i32, name: &'static str) -> InvocationError {
        InvocationError::Rpc(RpcError {
            code,
            name: name.to_string(),
            value: None,
            caused_by: None,
        })
    }

    const NON_FATAL_CHANNEL_ERRORS: &[(i32, &str)] = &[
        (400, "PERSISTENT_TIMESTAMP_EMPTY"),
        (400, "PERSISTENT_TIMESTAMP_INVALID"),
        (400, "CHANNEL_INVALID"),
        (403, "CHANNEL_PUBLIC_GROUP_NA"),
        (400, "CHANNEL_PRIVATE"),
    ];

    #[tokio::test]
    async fn channel_difference_non_fatal_errors_drop_cursor_without_aborting_without_durable() {
        for &(code, name) in NON_FATAL_CHANNEL_ERRORS {
            let session = build_session(0).await;
            let pool = SenderPool::new(session, 123);
            let channel_calls = Arc::new(AtomicUsize::new(0));
            let calls = Arc::clone(&channel_calls);
            let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
                let id = u32::from_le_bytes(body[..4].try_into().unwrap());
                if id == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID
                {
                    Ok(empty_diff_bytes())
                } else if id
                    == <tl::functions::updates::GetChannelDifference as tl::Identifiable>::CONSTRUCTOR_ID
                {
                    calls.fetch_add(1, Ordering::AcqRel);
                    Err(rpc_err(code, name))
                } else {
                    panic!("unexpected constructor id: {id:#x}");
                }
            });
            let (tx, rx) = mpsc::channel(4);
            let mut receiver = UpdatesReceiver::create(
                pool.handle.thin.clone(),
                pool.handle.session.clone(),
                rx,
                UpdatesConfiguration { catch_up: true },
            )
            .await
            .unwrap();
            tx.send(encrypted_update(41, 2)).await.unwrap();
            tx.send(encrypted_update(42, 3)).await.unwrap();
            let mut delivered = 0;
            while delivered < 2 {
                let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
                    .await
                    .unwrap()
                    .expect("non-fatal channel diff error must not abort UpdatesReceiver");
                delivered += batch.0.len();
            }
            assert_eq!(delivered, 2);
            // Poll once more after live updates drain so the pending channel diff runs.
            let _ = tokio::time::timeout(Duration::from_millis(50), receiver.next()).await;
            assert_eq!(channel_calls.load(Ordering::Acquire), 1, "{name}");
            let state = receiver.message_box.session_state();
            assert!(state.channels.is_empty(), "{name}");
            assert_eq!((state.pts, state.qts), (10, 42), "{name}");
            let _ = pool.handle.quit();
        }
    }

    #[tokio::test]
    async fn channel_difference_non_fatal_errors_preserve_durable_ingress_and_avoid_retry_loop() {
        for &(code, name) in NON_FATAL_CHANNEL_ERRORS {
            let session = build_session(0).await;
            let baseline = MessageBoxes::load(session.updates_state().await.unwrap())
                .durable_checkpoint()
                .unwrap();
            let pool = SenderPool::new(session, 123);
            let active_permits = Arc::new(AtomicUsize::new(0));
            let cancelled_permits = Arc::new(AtomicUsize::new(0));
            let hook = Arc::new(TestHook::new(
                baseline,
                Arc::clone(&active_permits),
                Arc::clone(&cancelled_permits),
            ));
            pool.handle
                .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
                .unwrap();
            let channel_calls = Arc::new(AtomicUsize::new(0));
            let calls = Arc::clone(&channel_calls);
            let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
                let id = u32::from_le_bytes(body[..4].try_into().unwrap());
                if id == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID
                {
                    Ok(empty_diff_bytes())
                } else if id
                    == <tl::functions::updates::GetChannelDifference as tl::Identifiable>::CONSTRUCTOR_ID
                {
                    calls.fetch_add(1, Ordering::AcqRel);
                    Err(rpc_err(code, name))
                } else {
                    panic!("unexpected constructor id: {id:#x}");
                }
            });
            let (tx, rx) = mpsc::channel(4);
            let mut receiver = UpdatesReceiver::create(
                pool.handle.thin.clone(),
                pool.handle.session.clone(),
                rx,
                UpdatesConfiguration { catch_up: true },
            )
            .await
            .unwrap();
            tx.send(encrypted_update(41, 2)).await.unwrap();
            tx.send(encrypted_update(42, 3)).await.unwrap();
            let mut delivered = 0;
            while delivered < 2 {
                let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
                    .await
                    .unwrap()
                    .expect("non-fatal channel diff error must not abort UpdatesReceiver");
                delivered += batch.0.len();
            }
            assert_eq!(delivered, 2);
            // Poll once more after live updates drain so the pending channel diff runs.
            let _ = tokio::time::timeout(Duration::from_millis(50), receiver.next()).await;
            assert_eq!(channel_calls.load(Ordering::Acquire), 1, "{name}");
            let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
                .unwrap()
                .session_state();
            assert!(persisted.channels.is_empty(), "{name}");
            assert_eq!((persisted.pts, persisted.qts), (10, 42), "{name}");
            drop(receiver);
            wait_for_permit_cancel(&active_permits, &cancelled_permits, 1).await;
            assert_eq!(active_permits.load(Ordering::Acquire), 0, "{name}");
            assert_eq!(cancelled_permits.load(Ordering::Acquire), 1, "{name}");
            let _ = pool.handle.quit();
        }
    }

    async fn wait_for_permit_cancel(
        active_permits: &AtomicUsize,
        cancelled_permits: &AtomicUsize,
        expected_cancelled: usize,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while active_permits.load(Ordering::Acquire) != 0
            || cancelled_permits.load(Ordering::Acquire) != expected_cancelled
        {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn account_difference_persistent_timestamp_empty_fails_closed_under_durable_ingress() {
        let session = build_session(5).await;
        let baseline = MessageBoxes::load(session.updates_state().await.unwrap())
            .durable_checkpoint()
            .unwrap();
        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            baseline.clone(),
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let _runner = pool
            .runner
            .spawn_mock_rpc(move |_dc, _body| Err(rpc_err(400, "PERSISTENT_TIMESTAMP_EMPTY")));
        let (_tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: true },
        )
        .await
        .unwrap();
        let err = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .expect_err("account-wide getDifference error must remain fail-closed");
        assert!(err.is("PERSISTENT_TIMESTAMP_EMPTY"));
        let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
            .unwrap()
            .session_state();
        assert_eq!((persisted.pts, persisted.qts), (10, 40));
        assert_eq!(persisted.channels.len(), 1);
        wait_for_permit_cancel(&active_permits, &cancelled_permits, 1).await;
        assert_eq!(active_permits.load(Ordering::Acquire), 0);
        assert_eq!(cancelled_permits.load(Ordering::Acquire), 1);
        drop(receiver);
        let _ = pool.handle.quit();
    }

    fn idle_checkpoint(state: UpdatesState) -> Vec<u8> {
        let mut machine = MessageBoxes::load(state.clone());
        let _ = machine.apply_difference(
            tl::types::updates::DifferenceEmpty {
                date: state.date.max(1),
                seq: state.seq,
            }
            .into(),
        );
        let bytes = machine.durable_checkpoint().unwrap();
        assert!(
            MessageBoxes::from_durable_checkpoint(&bytes)
                .unwrap()
                .get_difference()
                .is_none()
        );
        bytes
    }

    fn encrypted_diff_bytes(qts: i32, pts: i32, date: i32, seq: i32) -> Vec<u8> {
        let diff: tl::enums::updates::Difference = tl::types::updates::Difference {
            new_messages: vec![],
            new_encrypted_messages: vec![
                tl::types::EncryptedMessageService {
                    random_id: qts as i64,
                    chat_id: 7,
                    date,
                    bytes: vec![qts as u8],
                }
                .into(),
            ],
            other_updates: vec![],
            chats: vec![],
            topics: None,
            users: vec![],
            state: tl::types::updates::State {
                pts,
                qts,
                date,
                seq,
                unread_count: 0,
            }
            .into(),
        }
        .into();
        diff.to_bytes()
    }

    #[tokio::test]
    async fn durable_idle_checkpoint_triggers_startup_account_difference_when_catch_up_enabled() {
        let session = build_session(5).await;
        let idle = idle_checkpoint(UpdatesState {
            pts: 10,
            qts: 40,
            date: 123,
            seq: 1,
            channels: vec![],
        });
        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            idle,
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let diff_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
            let id = u32::from_le_bytes(body[..4].try_into().unwrap());
            if id == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID {
                calls.fetch_add(1, Ordering::AcqRel);
                Ok(encrypted_diff_bytes(41, 10, 124, 1))
            } else {
                panic!("unexpected constructor id: {id:#x}");
            }
        });
        let (tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: true },
        )
        .await
        .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .expect("startup catch-up must invoke GetDifference immediately")
            .unwrap();
        assert_eq!(first.0.len(), 1);
        assert_eq!(diff_calls.load(Ordering::Acquire), 1);
        let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
            .unwrap()
            .session_state();
        assert_eq!((persisted.pts, persisted.qts), (10, 41));

        tx.send(encrypted_update(42, 2)).await.unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second.0.len(), 1);
        assert_eq!(diff_calls.load(Ordering::Acquire), 1);
        let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
            .unwrap()
            .session_state();
        assert_eq!((persisted.pts, persisted.qts), (10, 42));
        drop(receiver);
        let _ = pool.handle.quit();
    }

    #[tokio::test]
    async fn durable_idle_checkpoint_skips_startup_difference_when_catch_up_disabled() {
        let session = build_session(5).await;
        let idle = idle_checkpoint(UpdatesState {
            pts: 10,
            qts: 40,
            date: 123,
            seq: 1,
            channels: vec![],
        });
        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            idle,
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let diff_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
            let id = u32::from_le_bytes(body[..4].try_into().unwrap());
            if id == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID {
                calls.fetch_add(1, Ordering::AcqRel);
            }
            panic!("unexpected RPC when catch_up=false: {id:#x}");
        });
        let (tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: false },
        )
        .await
        .unwrap();
        tx.send(encrypted_update(41, 2)).await.unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.0.len(), 1);
        assert_eq!(diff_calls.load(Ordering::Acquire), 0);
        let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
            .unwrap()
            .session_state();
        assert_eq!((persisted.pts, persisted.qts), (10, 41));
        drop(receiver);
        let _ = pool.handle.quit();
    }

    #[tokio::test]
    async fn durable_pristine_zero_checkpoint_uses_get_state_not_get_difference() {
        let session = Arc::new(MemorySession::default());
        session.set_home_dc_id(2).await.unwrap();
        session
            .cache_peer(PeerInfo::User {
                id: 7,
                auth: Some(PeerAuth::from_hash(11)),
                bot: Some(false),
                is_self: Some(true),
            })
            .await
            .unwrap();
        let pristine = MessageBoxes::new().durable_checkpoint().unwrap();
        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            pristine,
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let state_calls = Arc::new(AtomicUsize::new(0));
        let diff_calls = Arc::new(AtomicUsize::new(0));
        let sc = Arc::clone(&state_calls);
        let dc = Arc::clone(&diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
            let id = u32::from_le_bytes(body[..4].try_into().unwrap());
            if id == <tl::functions::updates::GetState as tl::Identifiable>::CONSTRUCTOR_ID {
                sc.fetch_add(1, Ordering::AcqRel);
                let state: tl::enums::updates::State = tl::types::updates::State {
                    pts: 10,
                    qts: 40,
                    date: 123,
                    seq: 1,
                    unread_count: 0,
                }
                .into();
                Ok(state.to_bytes())
            } else if id
                == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID
            {
                dc.fetch_add(1, Ordering::AcqRel);
                panic!("pristine checkpoint must not invoke GetDifference");
            } else {
                panic!("unexpected constructor id: {id:#x}");
            }
        });
        let (tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: true },
        )
        .await
        .unwrap();
        tx.send(encrypted_update(41, 2)).await.unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.0.len(), 1);
        assert_eq!(state_calls.load(Ordering::Acquire), 1);
        assert_eq!(diff_calls.load(Ordering::Acquire), 0);
        let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
            .unwrap()
            .session_state();
        assert_eq!((persisted.pts, persisted.qts), (10, 41));
        drop(receiver);
        let _ = pool.handle.quit();
    }

    #[tokio::test]
    async fn durable_channel_only_zero_account_checkpoint_does_not_invent_common_cursor() {
        let session = build_session(5).await;
        let mut machine = MessageBoxes::new();
        machine.try_set_channel_state(43, 5);
        let channel_only = machine.durable_checkpoint().unwrap();
        assert_eq!(machine.session_state().pts, 0);
        assert_eq!(machine.session_state().qts, 0);
        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            channel_only,
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let diff_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
            let id = u32::from_le_bytes(body[..4].try_into().unwrap());
            if id == <tl::functions::updates::GetDifference as tl::Identifiable>::CONSTRUCTOR_ID {
                calls.fetch_add(1, Ordering::AcqRel);
            }
            panic!("channel-only zero-account checkpoint must not invoke RPC: {id:#x}");
        });
        let (tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: true },
        )
        .await
        .unwrap();
        tx.send(encrypted_update(1, 1)).await.unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.0.len(), 1);
        assert_eq!(diff_calls.load(Ordering::Acquire), 0);
        let persisted = MessageBoxes::from_durable_checkpoint(&hook.checkpoint.lock().unwrap())
            .unwrap()
            .session_state();
        assert_eq!((persisted.pts, persisted.qts), (0, 1));
        assert_eq!(persisted.channels.len(), 1);
        drop(receiver);
        let _ = pool.handle.quit();
    }

    #[tokio::test]
    async fn live_socket_update_preempts_pending_channel_difference() {
        let session = build_session(5).await;
        let mut machine = MessageBoxes::load(session.updates_state().await.unwrap());
        let _ = machine
            .apply_difference(tl::types::updates::DifferenceEmpty { date: 123, seq: 1 }.into());
        // Channel 77 remains in getting_diff_for while account diff is idle.
        assert!(machine.get_difference().is_none());
        assert!(machine.get_channel_difference().is_some());
        let baseline = machine.durable_checkpoint().unwrap();

        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            baseline,
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let channel_diff_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&channel_diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
            let id = u32::from_le_bytes(body[..4].try_into().unwrap());
            if id
                == <tl::functions::updates::GetChannelDifference as tl::Identifiable>::CONSTRUCTOR_ID
            {
                calls.fetch_add(1, Ordering::AcqRel);
            }
            Err(rpc_err(400, "PERSISTENT_TIMESTAMP_EMPTY"))
        });
        let (tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: false },
        )
        .await
        .unwrap();
        // Queue a live secret-chat update before polling next().
        // Notice: `UpdateNewEncryptedMessage` has `Key::Secondary`, which is NOT blocked
        // by `Key::Channel(77)` in `getting_diff_for`, so it must arrive immediately.
        tx.send(encrypted_update(41, 2)).await.unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.0.len(), 1);
        assert_eq!(
            channel_diff_calls.load(Ordering::Acquire),
            0,
            "live socket update must preempt pending getChannelDifference"
        );
        drop(receiver);
        let _ = pool.handle.quit();
    }

    #[tokio::test]
    async fn durable_live_update_preempts_pending_channel_difference() {
        let session = build_session(5).await;
        let mut machine = MessageBoxes::load(session.updates_state().await.unwrap());
        let _ = machine
            .apply_difference(tl::types::updates::DifferenceEmpty { date: 123, seq: 1 }.into());
        assert!(machine.get_difference().is_none());
        assert!(machine.get_channel_difference().is_some());
        let baseline = machine.durable_checkpoint().unwrap();

        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            baseline,
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let channel_diff_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&channel_diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, body| {
            let id = u32::from_le_bytes(body[..4].try_into().unwrap());
            if id
                == <tl::functions::updates::GetChannelDifference as tl::Identifiable>::CONSTRUCTOR_ID
            {
                calls.fetch_add(1, Ordering::AcqRel);
            }
            Err(rpc_err(400, "PERSISTENT_TIMESTAMP_EMPTY"))
        });
        let (_tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: false },
        )
        .await
        .unwrap();
        // Stage directly through DurableIngressHook (how real socket traffic enters).
        crate::DurableIngressHook::stage_live(hook.as_ref(), 2, &encrypted_update(41, 2)).unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.0.len(), 1);
        assert_eq!(
            channel_diff_calls.load(Ordering::Acquire),
            0,
            "durable staged live update must preempt pending getChannelDifference"
        );
        drop(receiver);
        let _ = pool.handle.quit();
    }

    #[tokio::test]
    async fn durable_live_encrypted_message_with_zero_or_lower_qts_delivers_monotonically() {
        let session = build_session(5).await;
        let mut initial = MessageBoxes::new();
        initial.set_state(tl::types::updates::State {
            pts: 10,
            qts: 427_181_692,
            date: 123,
            seq: 5,
            unread_count: 0,
        });
        let pool = SenderPool::new(session, 123);
        let active_permits = Arc::new(AtomicUsize::new(0));
        let cancelled_permits = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(TestHook::new(
            initial.durable_checkpoint().unwrap(),
            Arc::clone(&active_permits),
            Arc::clone(&cancelled_permits),
        ));
        pool.handle
            .install_durable_ingress(Arc::clone(&hook) as Arc<dyn crate::DurableIngressHook>)
            .unwrap();
        let diff_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&diff_calls);
        let _runner = pool.runner.spawn_mock_rpc(move |_dc, _body| {
            calls.fetch_add(1, Ordering::AcqRel);
            Ok(
                tl::enums::updates::Difference::Empty(tl::types::updates::DifferenceEmpty {
                    date: 124,
                    seq: 5,
                })
                .to_bytes(),
            )
        });
        let (_tx, rx) = mpsc::channel(4);
        let mut receiver = UpdatesReceiver::create(
            pool.handle.thin.clone(),
            pool.handle.session.clone(),
            rx,
            UpdatesConfiguration { catch_up: false },
        )
        .await
        .unwrap();

        // 1. Live encrypted message with qts == 0 (NO_PTS sentinel).
        crate::DurableIngressHook::stage_live(hook.as_ref(), 2, &encrypted_update(0, 6)).unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.0.len(), 1);

        // 2. Live encrypted message with lower positive qts and stale seq.
        crate::DurableIngressHook::stage_live(hook.as_ref(), 2, &encrypted_update(100, 5)).unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), receiver.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second.0.len(), 1);

        let persisted = MessageBoxes::from_durable_checkpoint(
            &crate::DurableIngressHook::restore(hook.as_ref()).unwrap(),
        )
        .unwrap()
        .session_state();
        assert_eq!(persisted.qts, 427_181_692);
        assert_eq!(persisted.seq, 6);
        assert_eq!(diff_calls.load(Ordering::Acquire), 0);

        drop(receiver);
        let _ = pool.handle.quit();
    }
}
