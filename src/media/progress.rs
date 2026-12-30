//! Opt-in caller-observable transfer progress callback scoped via `tokio::task_local!`.
//!
//! Progress snapshots contain strictly numeric counters and direction metadata—never
//! filenames, chat identifiers, or cryptographic key material.

use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Direction of an encrypted secret-chat transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

/// Non-secret progress update emitted after each completed upload part or download chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferProgress {
    pub transfer_id: u64,
    pub direction: TransferDirection,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub parts_done: usize,
    pub parts_total: usize,
}

/// Shared observer callback invoked on transfer progress updates.
pub type ProgressObserver = Arc<dyn Fn(TransferProgress) + Send + Sync>;

static NEXT_TRANSFER_ID: AtomicU64 = AtomicU64::new(1);

tokio::task_local! {
    static ACTIVE_OBSERVER: ProgressObserver;
}

/// Allocate a process-local monotonic identifier correlating parts of one transfer.
pub(crate) fn next_transfer_id() -> u64 {
    NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed)
}

/// Scope a non-blocking progress observer around an upload, download, or batch future.
pub async fn scope_transfer_progress<F, Fut>(observer: F, future: Fut) -> Fut::Output
where
    F: Fn(TransferProgress) + Send + Sync + 'static,
    Fut: Future,
{
    ACTIVE_OBSERVER.scope(Arc::new(observer), future).await
}

pub(crate) fn capture_progress_observer() -> Option<ProgressObserver> {
    ACTIVE_OBSERVER.try_with(Arc::clone).ok()
}

pub(crate) async fn scope_observer<F: Future>(
    observer: Option<ProgressObserver>,
    future: F,
) -> F::Output {
    match observer {
        Some(observer) => ACTIVE_OBSERVER.scope(observer, future).await,
        None => future.await,
    }
}

/// Emit one progress update if an observer is active; observer panics are swallowed cleanly.
pub(crate) fn emit_transfer_progress(progress: TransferProgress) {
    let _ = ACTIVE_OBSERVER.try_with(|observer| {
        let _ = catch_unwind(AssertUnwindSafe(|| observer(progress)));
    });
}

/// Emit progress for a transfer tracking `bytes_done` and `parts_done` atomically.
pub(crate) struct ProgressTracker {
    transfer_id: u64,
    direction: TransferDirection,
    bytes_total: u64,
    parts_total: usize,
    bytes_done: Arc<AtomicU64>,
    parts_done: Arc<std::sync::atomic::AtomicUsize>,
}

impl ProgressTracker {
    pub(crate) fn new(direction: TransferDirection, bytes_total: u64, parts_total: usize) -> Self {
        Self {
            transfer_id: next_transfer_id(),
            direction,
            bytes_total,
            parts_total,
            bytes_done: Arc::new(AtomicU64::new(0)),
            parts_done: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub(crate) fn clone_handle(&self) -> Self {
        Self {
            transfer_id: self.transfer_id,
            direction: self.direction,
            bytes_total: self.bytes_total,
            parts_total: self.parts_total,
            bytes_done: Arc::clone(&self.bytes_done),
            parts_done: Arc::clone(&self.parts_done),
        }
    }

    pub(crate) fn record(&self, delta_bytes: usize) {
        let bytes_done = self
            .bytes_done
            .fetch_add(delta_bytes as u64, Ordering::AcqRel)
            .saturating_add(delta_bytes as u64)
            .min(self.bytes_total);
        let parts_done = self
            .parts_done
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
            .min(self.parts_total);
        emit_transfer_progress(TransferProgress {
            transfer_id: self.transfer_id,
            direction: self.direction,
            bytes_done,
            bytes_total: self.bytes_total,
            parts_done,
            parts_total: self.parts_total,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn observer_propagates_and_swallows_panics() {
        // Calling outside a scope is a safe no-op.
        emit_transfer_progress(TransferProgress {
            transfer_id: 1,
            direction: TransferDirection::Upload,
            bytes_done: 10,
            bytes_total: 10,
            parts_done: 1,
            parts_total: 1,
        });

        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        scope_transfer_progress(move |p| seen_clone.lock().unwrap().push(p), async {
            let captured = capture_progress_observer();
            let tracker = ProgressTracker::new(TransferDirection::Download, 100, 2);
            let worker = tracker.clone_handle();
            tokio::spawn(scope_observer(captured, async move {
                worker.record(40);
            }))
            .await
            .unwrap();
            tracker.record(60);
        })
        .await;
        {
            let events = seen.lock().unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].bytes_done, 40);
            assert_eq!(events[1].bytes_done, 100);
            assert_eq!(events[1].parts_done, 2);
            assert_eq!(events[0].transfer_id, events[1].transfer_id);
        }

        // Panicking observer must not abort the transfer future.
        let value = scope_transfer_progress(|_| panic!("observer boom"), async {
            let tracker = ProgressTracker::new(TransferDirection::Upload, 16, 1);
            tracker.record(16);
            42
        })
        .await;
        assert_eq!(value, 42);
    }
}
