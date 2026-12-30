use super::*;
use crate::storage::RuntimePolicy;
use std::future::Future;

pub(super) type PendingIdentity = Arc<Mutex<Option<(i32, i64)>>>;
pub(super) struct Scope {
    pub(super) identity: usize,
    pub(super) pending: PendingIdentity,
    pub(super) owner: u64,
}
pub(super) static NEXT_SCOPE: AtomicU64 = AtomicU64::new(1);
tokio::task_local! { pub(super) static SCOPE: Scope; }
pub(crate) async fn scope<F: Future>(identity: usize, future: F) -> F::Output {
    scope_pending(identity, Arc::default(), future).await
}
pub(super) async fn scope_pending<F: Future>(
    identity: usize,
    pending: PendingIdentity,
    future: F,
) -> F::Output {
    SCOPE
        .scope(
            Scope {
                identity,
                pending,
                owner: NEXT_SCOPE.fetch_add(1, Ordering::AcqRel),
            },
            future,
        )
        .await
}
pub(crate) fn nested(identity: usize) -> bool {
    SCOPE
        .try_with(|current| current.identity == identity)
        .unwrap_or(false)
}
pub(crate) fn note_pending(identity: usize, chat_id: i32, random_id: i64) {
    let _ = SCOPE.try_with(|scope| {
        if scope.identity == identity
            && let Ok(mut pending) = scope.pending.lock()
        {
            *pending = Some((chat_id, random_id));
        }
    });
}
pub(crate) struct WorkBudget {
    pub policy: Option<RuntimePolicy>,
    pub(super) active: AtomicUsize,
    pub(crate) changed: Notify,
}
impl WorkBudget {
    pub fn new(policy: Option<RuntimePolicy>) -> Result<Arc<Self>> {
        if policy.is_some_and(|p| {
            !p.operation_seconds.is_finite()
                || p.operation_seconds <= 0.0
                || p.operation_seconds > 60.0
                || !p.cleanup_seconds.is_finite()
                || p.cleanup_seconds <= 0.0
                || p.cleanup_seconds > 30.0
                || p.tasks == 0
                || p.tasks > 64
        }) {
            return Err(Error::Capacity);
        }
        Ok(Arc::new(Self {
            policy,
            active: AtomicUsize::new(0),
            changed: Notify::new(),
        }))
    }
    pub fn acquire(self: &Arc<Self>, count: usize) -> Result<WorkPermit> {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            let next = current.checked_add(count).ok_or(Error::Capacity)?;
            if self.policy.is_some_and(|p| next > p.tasks) {
                return Err(Error::Capacity);
            }
            match self.active.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(WorkPermit {
                        budget: Arc::clone(self),
                        count,
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }
}
pub(crate) struct WorkPermit {
    budget: Arc<WorkBudget>,
    count: usize,
}
impl WorkPermit {
    pub fn take_one(&mut self) -> Option<Self> {
        if self.count == 0 {
            return None;
        }
        self.count -= 1;
        Some(Self {
            budget: Arc::clone(&self.budget),
            count: 1,
        })
    }
}
impl Drop for WorkPermit {
    fn drop(&mut self) {
        self.budget.active.fetch_sub(self.count, Ordering::AcqRel);
        self.budget.changed.notify_waiters();
    }
}
pub(super) struct PayloadRelease(Mutex<Option<Box<dyn FnOnce() + Send>>>);
impl Drop for PayloadRelease {
    fn drop(&mut self) {
        if let Ok(mut callback) = self.0.lock()
            && let Some(release) = callback.take()
        {
            release();
        }
    }
}
pub(crate) struct PayloadReservation(pub(super) Arc<PayloadRelease>);
impl PayloadReservation {
    pub fn empty() -> Self {
        Self(Arc::new(PayloadRelease(Mutex::new(None))))
    }
    pub(super) fn new(release: impl FnOnce() + Send + 'static) -> Self {
        let resource = Arc::new(PayloadRelease(Mutex::new(Some(Box::new(release)))));
        crate::media::blocking::retain(&resource);
        Self(resource)
    }
}
#[derive(Default)]
pub(crate) struct Cancellation {
    pub(super) cancelled: AtomicBool,
    notify: Notify,
}
impl Cancellation {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }
    pub(super) async fn wait(&self) {
        loop {
            let changed = self.notify.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.cancelled.load(Ordering::Acquire) {
                return;
            }
            changed.await;
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkKind {
    Ordinary,
    Accept,
    Retry,
    Rekey,
    File,
    Receive,
    Create,
    Persistence,
    Resume,
}
#[derive(Default)]
pub(crate) struct Headroom(pub(super) BTreeMap<u64, (usize, usize)>);
impl Headroom {
    pub(super) fn maximum(&self) -> (usize, usize) {
        self.0.values().fold((0, 0), |(records, bytes), amount| {
            (records.max(amount.0), bytes.max(amount.1))
        })
    }
}
