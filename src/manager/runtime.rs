use super::*;
use crate::storage::{RuntimeRefusal, StoreMode};
use std::future::Future;
#[path = "runtime_budget.rs"]
mod budget;
pub(crate) use budget::*;

impl<S: Storage + 'static, T: Transport> SecretChatManager<S, T> {
    pub(crate) fn reserve_headroom(
        &self,
        id: i32,
        records: usize,
        bytes: usize,
    ) -> Result<PayloadReservation> {
        if !matches!(
            self.protocol(|p| Ok(p.mode()))?,
            StoreMode::Bounded | StoreMode::Ingress
        ) {
            return Ok(PayloadReservation::empty());
        }
        let identity = Arc::as_ptr(&self.inner) as usize;
        let owner = SCOPE
            .try_with(|scope| (scope.identity == identity).then_some(scope.owner))
            .ok()
            .flatten()
            .ok_or(Error::InvalidState)?;
        let lease = self.inner.reservation.fetch_add(1, Ordering::AcqRel);
        if lease == 0 {
            return Err(Error::Capacity);
        }
        self.protocol(|p| {
            let mut held = self.inner.headroom.lock().map_err(|_| Error::Storage)?;
            let key = (id, owner);
            let previous = held.get(&key).map(Headroom::maximum);
            let requested = (
                records.max(previous.map_or(0, |v| v.0)),
                bytes.max(previous.map_or(0, |v| v.1)),
            );
            let (other_records, other_bytes) = held
                .iter()
                .filter(|((chat, token), _)| *chat == id && *token != owner)
                .try_fold((0usize, 0usize), |(rs, bs), (_, amount)| {
                    Ok::<_, Error>((
                        rs.checked_add(amount.maximum().0).ok_or(Error::Capacity)?,
                        bs.checked_add(amount.maximum().1).ok_or(Error::Capacity)?,
                    ))
                })?;
            p.admit_budget(
                id,
                requested
                    .0
                    .checked_add(other_records)
                    .ok_or(Error::Capacity)?,
                requested
                    .1
                    .checked_add(other_bytes)
                    .ok_or(Error::Capacity)?,
            )?;
            held.entry(key)
                .or_default()
                .0
                .insert(lease, (records, bytes));
            Ok(())
        })?;
        let weak = Arc::downgrade(&self.inner);
        Ok(PayloadReservation::new(move || {
            if let Some(inner) = weak.upgrade()
                && let Ok(mut held) = inner.headroom.lock()
                && let Some(leases) = held.get_mut(&(id, owner))
            {
                leases.0.remove(&lease);
                if leases.0.is_empty() {
                    held.remove(&(id, owner));
                }
            }
        }))
    }
    pub(crate) fn runtime_refuse(&self, id: Option<i32>, reason: RuntimeRefusal, lost: bool) {
        if let Some(id) = id {
            self.cancel_runtime(id);
            if self
                .protocol(|p| p.runtime_refused(id, reason, lost))
                .is_err()
            {
                tracing::warn!("Secret-chat runtime refusal could not be committed");
            }
            if self
                .protocol(|p| Ok(p.mode()))
                .is_ok_and(|mode| mode == StoreMode::Protected)
            {
                self.emit_suspended(id);
            }
        }
    }
    pub(crate) fn emit_suspended(&self, id: i32) {
        if self
            .inner
            .diagnosed
            .lock()
            .is_ok_and(|mut diagnosed| diagnosed.insert(id))
        {
            self.emit(Event::DecryptFailed {
                chat_id: id,
                reason: "transient processing stopped; chat suspended",
            });
        }
    }
    pub(crate) fn cancel_runtime(&self, id: i32) {
        if self
            .protocol(|p| Ok(p.snapshot(id).is_ok()))
            .unwrap_or(false)
        {
            if let Ok(token) = self.cancellation(id) {
                token.cancel();
            }
            let _ = self.bump_epoch(id);
            self.inner.dispatch.cancel_chat(id);
        }
    }
    pub(crate) fn fence_runtime(&self) -> u64 {
        let _publication = self
            .inner
            .runtime_state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.fence_runtime_locked()
    }
    pub(crate) fn fence_runtime_from(&self, expected: u64) -> Result<u64> {
        let _publication = self
            .inner
            .runtime_state
            .lock()
            .map_err(|_| Error::Storage)?;
        if self.inner.generation.load(Ordering::Acquire) != expected {
            return Err(Error::ManagerStopping);
        }
        Ok(self.fence_runtime_locked())
    }
    // Both callers hold runtime_state; the returned generation belongs to this
    // precise fence, rather than a later concurrently observed shutdown.
    fn fence_runtime_locked(&self) -> u64 {
        self.inner.startup_complete.store(false, Ordering::Release);
        let exempt = self
            .inner
            .stop_callers
            .lock()
            .map(|ids| ids.clone())
            .unwrap_or_default();
        self.inner.dispatch.fence_except(&exempt);
        self.inner.stopping.store(true, Ordering::Release);
        let generation = self
            .inner
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        if let Ok(token) = self.inner.creation_cancel.lock() {
            token.cancel();
        }
        if let Ok(tokens) = self.inner.cancellations.lock() {
            for token in tokens.values() {
                token.cancel();
            }
        }
        generation
    }
    fn cancellation(&self, id: i32) -> Result<Arc<Cancellation>> {
        if !self.protocol(|p| Ok(p.snapshot(id).is_ok()))? {
            return Ok(Arc::default());
        }
        Ok(Arc::clone(
            self.inner
                .cancellations
                .lock()
                .map_err(|_| Error::Storage)?
                .entry(id)
                .or_default(),
        ))
    }
    pub(crate) fn reserve_payload(
        &self,
        id: Option<i32>,
        amount: usize,
    ) -> Result<PayloadReservation> {
        if amount == 0 || self.inner.work.policy.is_none() {
            return Ok(PayloadReservation::empty());
        }
        let token = self.inner.reservation.fetch_add(1, Ordering::AcqRel);
        if token == 0 {
            return Err(Error::Capacity);
        }
        if let Err(error) = self.protocol(|p| p.reserve_external(id, token, amount)) {
            self.runtime_refuse(id, RuntimeRefusal::Capacity, false);
            return Err(error);
        }
        self.inner.expiry_changed.notify_one();
        let weak = Arc::downgrade(&self.inner);
        Ok(PayloadReservation::new(move || {
            if let Some(inner) = weak.upgrade()
                && let Ok(mut protocol) = inner.protocol.lock()
            {
                protocol.release_external(token);
                inner.expiry_changed.notify_one();
            }
        }))
    }
    pub(crate) fn with_operation<'a, R: Send + 'a, F: Future<Output = Result<R>> + Send + 'a>(
        &'a self,
        id: Option<i32>,
        kind: WorkKind,
        future: F,
    ) -> transport::BoxFuture<'a, Result<R>> {
        self.with_payload_operation(id, kind, 0, future)
    }
    pub(crate) fn with_payload_operation<
        'a,
        R: Send + 'a,
        F: Future<Output = Result<R>> + Send + 'a,
    >(
        &'a self,
        id: Option<i32>,
        kind: WorkKind,
        amount: usize,
        future: F,
    ) -> transport::BoxFuture<'a, Result<R>> {
        self.with_file_timeout_operation(id, kind, amount, future)
    }
    pub(crate) fn with_file_timeout_operation<
        'a,
        R: Send + 'a,
        F: Future<Output = Result<R>> + Send + 'a,
    >(
        &'a self,
        id: Option<i32>,
        kind: WorkKind,
        amount: usize,
        future: F,
    ) -> transport::BoxFuture<'a, Result<R>> {
        Box::pin(async move {
            if matches!(kind, WorkKind::Create | WorkKind::Accept)
                && !self.inner.accepting_requests.load(Ordering::Acquire)
            {
                return Err(Error::Paused);
            }
            let Some(policy) = self.inner.work.policy else {
                if kind == WorkKind::File {
                    let progress = Arc::new(AtomicU64::new(0));
                    let limiters = self.transfer_limiters();
                    return crate::media::scope_transfer_with_limiters(
                        self.transfer_config(),
                        progress,
                        Some(limiters),
                        future,
                    )
                    .await;
                }
                return future.await;
            };
            let mode = self.protocol(|p| Ok(p.mode()))?;
            if mode == StoreMode::Protected
                && (kind == WorkKind::Persistence || !self.inner.running.load(Ordering::Acquire))
            {
                return Err(Error::Paused);
            }
            let generation = self.generation()?;
            let operation = match kind {
                WorkKind::Receive => crate::storage::Operation::Receive,
                WorkKind::Create => crate::storage::Operation::Create,
                WorkKind::Accept => crate::storage::Operation::Accept,
                WorkKind::Retry => crate::storage::Operation::Retry,
                WorkKind::Rekey => crate::storage::Operation::Rekey,
                WorkKind::File | WorkKind::Persistence => crate::storage::Operation::File,
                WorkKind::Resume => crate::storage::Operation::Resume,
                WorkKind::Ordinary => crate::storage::Operation::Send,
            };
            if self
                .inner
                .options
                .admission
                .as_ref()
                .is_some_and(|admit| !admit(id, operation))
            {
                self.runtime_refuse(id, RuntimeRefusal::Capacity, kind == WorkKind::Receive);
                return Err(Error::Paused);
            }
            let cancellation = if kind == WorkKind::Resume {
                None
            } else if matches!(kind, WorkKind::Create | WorkKind::Accept) && id.is_none() {
                Some(Arc::clone(
                    &*self
                        .inner
                        .creation_cancel
                        .lock()
                        .map_err(|_| Error::Storage)?,
                ))
            } else {
                id.map(|id| self.cancellation(id)).transpose()?
            };
            self.check_generation(generation)?;
            if cancellation
                .as_ref()
                .is_some_and(|c| c.cancelled.load(Ordering::Acquire))
            {
                return Err(Error::Paused);
            }
            let identity = Arc::as_ptr(&self.inner) as usize;
            let already_owned = nested(identity);
            let pending: PendingIdentity = Arc::default();
            let mut deadline_hit = false;
            let permit = if already_owned {
                None
            } else {
                match self.inner.work.acquire(1) {
                    Ok(permit) => Some(Arc::new(permit)),
                    Err(error) => {
                        self.runtime_refuse(
                            id,
                            RuntimeRefusal::Capacity,
                            kind == WorkKind::Receive,
                        );
                        return Err(error);
                    }
                }
            };
            let _payload = self.reserve_payload(id, amount)?;
            let mut guard = OperationGuard {
                manager: self.clone(),
                id,
                kind,
                generation,
                mode,
                armed: true,
                creation_generation: self.inner.creation_generation.load(Ordering::Acquire),
            };
            let interrupt = async {
                if let Some(cancellation) = cancellation {
                    cancellation.wait().await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            let mut held: Vec<Arc<dyn Send + Sync>> = vec![_payload.0.clone()];
            if let Some(permit) = &permit {
                held.push(permit.clone());
            }
            let cancellable = crate::media::blocking::resources(held, async {
                tokio::select! {result=future=>Some(result),_=interrupt=>None}
            });
            let result = if already_owned {
                if kind == WorkKind::File {
                    let progress = Arc::new(AtomicU64::new(0));
                    let limiters = self.transfer_limiters();
                    match crate::media::scope_transfer_with_limiters(
                        self.transfer_config(),
                        progress,
                        Some(limiters),
                        cancellable,
                    )
                    .await
                    {
                        Some(result) => result,
                        None => {
                            guard.armed = false;
                            Err(Error::Paused)
                        }
                    }
                } else {
                    match cancellable.await {
                        Some(result) => result,
                        None => {
                            guard.armed = false;
                            Err(Error::Paused)
                        }
                    }
                }
            } else if kind == WorkKind::File {
                let progress = Arc::new(AtomicU64::new(0));
                let limiters = self.transfer_limiters();
                let stall_window = file_stall_window(policy.operation_seconds);
                let mut last_up = limiters.upload_activity_count();
                let mut last_down = limiters.download_activity_count();
                let max_total =
                    Duration::from_secs_f64((policy.operation_seconds * 120.0).max(3600.0));
                let started = tokio::time::Instant::now();
                let waiters = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
                let outcome = Box::pin(scope_pending(
                    identity,
                    Arc::clone(&pending),
                    crate::media::scope_waiters(
                        Arc::clone(&waiters),
                        crate::media::scope_transfer_with_limiters(
                            self.transfer_config(),
                            Arc::clone(&progress),
                            Some(limiters.clone()),
                            async {
                                let mut cancellable = Box::pin(cancellable);
                                loop {
                                    tokio::select! {
                                        res = &mut cancellable => break Ok(res),
                                        _ = tokio::time::sleep(stall_window) => {
                                            let up_now = limiters.upload_activity_count();
                                            let down_now = limiters.download_activity_count();
                                            let up_advanced = up_now != last_up;
                                            let down_advanced = down_now != last_down;
                                            last_up = up_now;
                                            last_down = down_now;
                                            let made_progress =
                                                progress.swap(0, Ordering::AcqRel) > 0
                                                    || (waiters.0.load(Ordering::Acquire) > 0
                                                        && up_advanced)
                                                    || (waiters.1.load(Ordering::Acquire) > 0
                                                        && down_advanced);
                                            if !made_progress || started.elapsed() >= max_total {
                                                break Err(());
                                            }
                                        }
                                    }
                                }
                            },
                        ),
                    ),
                ))
                .await;
                match outcome {
                    Ok(Some(result)) => result,
                    Ok(None) => {
                        guard.armed = false;
                        Err(Error::Paused)
                    }
                    Err(()) => {
                        log_file_stall_timeout(
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                            u64::try_from(stall_window.as_millis()).unwrap_or(u64::MAX),
                        );
                        let has_pending = pending.lock().ok().is_some_and(|slot| slot.is_some());
                        if mode != StoreMode::Protected && !has_pending {
                            guard.armed = false;
                            Err(Error::Transport)
                        } else {
                            deadline_hit = true;
                            self.runtime_refuse(
                                id,
                                RuntimeRefusal::Deadline,
                                kind == WorkKind::Receive,
                            );
                            guard.armed = mode == StoreMode::Protected
                                && id.is_none()
                                && kind == WorkKind::Create;
                            Err(Error::Paused)
                        }
                    }
                }
            } else {
                match Box::pin(scope_pending(
                    identity,
                    Arc::clone(&pending),
                    tokio::time::timeout(
                        Duration::from_secs_f64(policy.operation_seconds),
                        cancellable,
                    ),
                ))
                .await
                {
                    Ok(Some(result)) => result,
                    Ok(None) => {
                        guard.armed = false;
                        Err(Error::Paused)
                    }
                    Err(_) => {
                        deadline_hit = true;
                        self.runtime_refuse(
                            id,
                            RuntimeRefusal::Deadline,
                            kind == WorkKind::Receive,
                        );
                        guard.armed = mode == StoreMode::Protected
                            && id.is_none()
                            && kind == WorkKind::Create;
                        Err(Error::Paused)
                    }
                }
            };
            if result.is_ok() || mode != StoreMode::Protected {
                guard.armed = false;
            }
            drop(guard);
            drop(permit);
            self.inner.expiry_changed.notify_one();
            if deadline_hit
                && matches!(mode, StoreMode::Bounded | StoreMode::Ingress)
                && kind != WorkKind::Receive
                && let Some((chat_id, random_id)) = *pending.lock().map_err(|_| Error::Storage)?
            {
                return Err(Error::SendPending {
                    chat_id,
                    random_id,
                    cause: crate::error::PendingCause::Deadline,
                });
            }
            if mode == StoreMode::Protected && result.is_err() {
                Err(Error::Paused)
            } else {
                result
            }
        })
    }
}
fn file_stall_window(operation_seconds: f64) -> Duration {
    let seconds = if operation_seconds < 5.0 {
        operation_seconds
    } else {
        (operation_seconds * 4.0).clamp(operation_seconds, 60.0)
    };
    Duration::from_secs_f64(seconds)
}

#[cold]
fn log_file_stall_timeout(elapsed_ms: u64, stall_window_ms: u64) {
    tracing::warn!(
        reason = "stall_window",
        elapsed_ms,
        stall_window_ms,
        "secret media transfer timed out without progress"
    );
}

struct OperationGuard<S: Storage + 'static, T: Transport> {
    manager: SecretChatManager<S, T>,
    id: Option<i32>,
    kind: WorkKind,
    generation: u64,
    creation_generation: u64,
    mode: StoreMode,
    armed: bool,
}
impl<S: Storage + 'static, T: Transport> Drop for OperationGuard<S, T> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Fences and publication use the same lock. No fence path drops an
        // operation guard: dispatch.fence_except only closes admissions.
        let _publication = self
            .manager
            .inner
            .runtime_state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if self.manager.inner.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        if self.mode == StoreMode::Protected {
            self.manager
                .runtime_refuse(self.id, RuntimeRefusal::Cancelled, false);
            if self.id.is_none()
                && self.kind == WorkKind::Create
                && self
                    .manager
                    .inner
                    .creation_generation
                    .compare_exchange(
                        self.creation_generation,
                        self.creation_generation.wrapping_add(1),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
            {
                let result = self.manager.protocol(|p| {
                    p.transaction(|state| {
                        crate::custody::transient::suspend_requests(state);
                        Ok(())
                    })
                });
                if result.is_err() {
                    tracing::warn!("An interrupted initial request could not be suspended");
                }
            }
        } else if self.kind == WorkKind::Receive {
            self.manager
                .runtime_refuse(self.id, RuntimeRefusal::Cancelled, true);
        }
    }
}
#[cfg(test)]
mod tests;
