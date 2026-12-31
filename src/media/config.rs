//! Transfer concurrency limits, global per-manager semaphores, and stall-aware progress tracking.
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Semaphore;

/// Tuning knobs for concurrent secret-chat uploads and downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferConfig {
    /// Concurrent part workers per upload (clamped to `1..=16`, default `8`).
    pub upload_workers: usize,
    /// Concurrent chunk workers per download (clamped to `1..=16`, default `8`).
    pub download_workers: usize,
    /// Maximum concurrent files in batch upload/save helpers (clamped to `1..=16`, default `4`).
    pub max_concurrent_transfers: usize,
    /// Retries per failed part/chunk on transient errors or `Ok(false)` (clamped to `0..=8`, default `3`).
    pub part_retries: usize,
    /// Maximum seconds to wait for a single `FLOOD_WAIT` response (clamped to `0..=120`, default `30`).
    /// Wait times exceeding this ceiling fail fast instead of retrying early into an active flood ban.
    pub max_flood_wait_seconds: u64,
}

impl Default for TransferConfig {
    fn default() -> Self {
        Self {
            upload_workers: 8,
            download_workers: 8,
            max_concurrent_transfers: 4,
            part_retries: 3,
            max_flood_wait_seconds: 30,
        }
    }
}

impl TransferConfig {
    /// Return a copy with every field clamped to safe operational bounds.
    pub fn sanitized(self) -> Self {
        Self {
            upload_workers: self.upload_workers.clamp(1, 16),
            download_workers: self.download_workers.clamp(1, 16),
            max_concurrent_transfers: self.max_concurrent_transfers.clamp(1, 16),
            part_retries: self.part_retries.clamp(0, 8),
            max_flood_wait_seconds: self.max_flood_wait_seconds.clamp(0, 120),
        }
    }
}

/// Manager-wide semaphores capping total in-flight upload and download part RPCs
/// across overlapping single-file and batch transfers.
#[derive(Clone)]
pub(crate) struct TransferLimiters {
    upload: Arc<Semaphore>,
    download: Arc<Semaphore>,
    upload_activity: Arc<AtomicU64>,
    download_activity: Arc<AtomicU64>,
}

/// Snapshot of the enclosing transfer's task-local config, progress counter,
/// global semaphores, and blocking-IO tracker/holds so spawned workers inherit them explicitly.
#[derive(Clone)]
pub(crate) struct TransferScope {
    config: TransferConfig,
    progress: Option<Arc<AtomicU64>>,
    limiters: Option<TransferLimiters>,
    observer: Option<super::progress::ProgressObserver>,
    tracker: Option<Arc<super::blocking::IoTracker>>,
    holds: Vec<Arc<dyn Send + Sync>>,
    waiters: Option<Arc<(AtomicU64, AtomicU64)>>,
}

impl TransferLimiters {
    pub(crate) fn new(config: TransferConfig) -> Self {
        Self::with_activity(
            config,
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
        )
    }

    pub(crate) fn with_activity(
        config: TransferConfig,
        upload_activity: Arc<AtomicU64>,
        download_activity: Arc<AtomicU64>,
    ) -> Self {
        let cfg = config.sanitized();
        Self {
            upload: Arc::new(Semaphore::new(cfg.upload_workers)),
            download: Arc::new(Semaphore::new(cfg.download_workers)),
            upload_activity,
            download_activity,
        }
    }

    pub(crate) fn activity_arcs(&self) -> (Arc<AtomicU64>, Arc<AtomicU64>) {
        (
            Arc::clone(&self.upload_activity),
            Arc::clone(&self.download_activity),
        )
    }

    #[cfg(test)]
    pub(crate) fn activity_count(&self) -> u64 {
        self.upload_activity
            .load(Ordering::Acquire)
            .wrapping_add(self.download_activity.load(Ordering::Acquire))
    }

    pub(crate) fn upload_activity_count(&self) -> u64 {
        self.upload_activity.load(Ordering::Acquire)
    }

    pub(crate) fn download_activity_count(&self) -> u64 {
        self.download_activity.load(Ordering::Acquire)
    }

    pub(crate) fn enter_upload_wait(&self) -> LimiterWaitGuard {
        let counter = ACTIVE_WAITERS
            .try_with(Arc::clone)
            .unwrap_or_else(|_| Arc::new((AtomicU64::new(0), AtomicU64::new(0))));
        counter.0.fetch_add(1, Ordering::AcqRel);
        LimiterWaitGuard {
            counter,
            is_download: false,
        }
    }

    pub(crate) fn enter_download_wait(&self) -> LimiterWaitGuard {
        let counter = ACTIVE_WAITERS
            .try_with(Arc::clone)
            .unwrap_or_else(|_| Arc::new((AtomicU64::new(0), AtomicU64::new(0))));
        counter.1.fetch_add(1, Ordering::AcqRel);
        LimiterWaitGuard {
            counter,
            is_download: true,
        }
    }
}

pub(crate) struct LimiterWaitGuard {
    counter: Arc<(AtomicU64, AtomicU64)>,
    is_download: bool,
}
impl Drop for LimiterWaitGuard {
    fn drop(&mut self) {
        if self.is_download {
            self.counter.1.fetch_sub(1, Ordering::AcqRel);
        } else {
            self.counter.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Default for TransferLimiters {
    fn default() -> Self {
        Self::new(TransferConfig::default())
    }
}

tokio::task_local! {
    static ACTIVE_CONFIG: TransferConfig;
    static ACTIVE_PROGRESS: Arc<AtomicU64>;
    static ACTIVE_LIMITERS: TransferLimiters;
    static ACTIVE_WAITERS: Arc<(AtomicU64, AtomicU64)>;
}

pub(crate) fn current_transfer_config() -> TransferConfig {
    ACTIVE_CONFIG
        .try_with(|cfg| *cfg)
        .unwrap_or_default()
        .sanitized()
}

pub(crate) fn current_upload_part_semaphore() -> Option<Arc<Semaphore>> {
    ACTIVE_LIMITERS
        .try_with(|limiters| Arc::clone(&limiters.upload))
        .ok()
}

pub(crate) fn current_download_part_semaphore() -> Option<Arc<Semaphore>> {
    ACTIVE_LIMITERS
        .try_with(|limiters| Arc::clone(&limiters.download))
        .ok()
}

pub(crate) fn current_limiters() -> Option<TransferLimiters> {
    ACTIVE_LIMITERS.try_with(Clone::clone).ok()
}

pub(crate) fn capture_transfer_scope() -> Option<TransferScope> {
    let progress = ACTIVE_PROGRESS.try_with(Arc::clone).ok();
    let config = current_transfer_config();
    let limiters = ACTIVE_LIMITERS.try_with(Clone::clone).ok();
    let observer = super::progress::capture_progress_observer();
    let tracker = super::blocking::capture_tracker();
    let holds = super::blocking::capture_holds();
    let waiters = ACTIVE_WAITERS.try_with(Arc::clone).ok();
    if progress.is_none()
        && limiters.is_none()
        && observer.is_none()
        && tracker.is_none()
        && holds.is_empty()
        && waiters.is_none()
    {
        return None;
    }
    Some(TransferScope {
        config,
        progress,
        limiters,
        observer,
        tracker,
        holds,
        waiters,
    })
}

pub(crate) async fn scope_captured<F: Future>(
    scope: Option<TransferScope>,
    future: F,
) -> F::Output {
    match scope {
        Some(scope) => {
            let inner = async {
                match scope.progress {
                    Some(progress) => {
                        scope_transfer_with_limiters(scope.config, progress, scope.limiters, future)
                            .await
                    }
                    None => match scope.limiters {
                        Some(limiters) => {
                            ACTIVE_CONFIG
                                .scope(
                                    scope.config.sanitized(),
                                    ACTIVE_LIMITERS.scope(limiters, future),
                                )
                                .await
                        }
                        None => future.await,
                    },
                }
            };
            let with_waiters = async {
                match scope.waiters {
                    Some(waiters) => ACTIVE_WAITERS.scope(waiters, inner).await,
                    None => inner.await,
                }
            };
            super::progress::scope_observer(
                scope.observer,
                super::blocking::scope_tracker_and_holds(scope.tracker, scope.holds, with_waiters),
            )
            .await
        }
        None => future.await,
    }
}

pub(crate) async fn scope_waiters<F: Future>(
    waiters: Arc<(AtomicU64, AtomicU64)>,
    future: F,
) -> F::Output {
    ACTIVE_WAITERS.scope(waiters, future).await
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn scope_transfer<F: Future>(
    config: TransferConfig,
    progress: Arc<AtomicU64>,
    future: F,
) -> F::Output {
    scope_transfer_with_limiters(config, progress, None, future).await
}

pub(crate) async fn scope_transfer_with_limiters<F: Future>(
    config: TransferConfig,
    progress: Arc<AtomicU64>,
    limiters: Option<TransferLimiters>,
    future: F,
) -> F::Output {
    let config = config.sanitized();
    match limiters {
        Some(limiters) => {
            ACTIVE_CONFIG
                .scope(
                    config,
                    ACTIVE_PROGRESS.scope(progress, ACTIVE_LIMITERS.scope(limiters, future)),
                )
                .await
        }
        None => {
            ACTIVE_CONFIG
                .scope(config, ACTIVE_PROGRESS.scope(progress, future))
                .await
        }
    }
}

/// Record forward transfer progress for the enclosing stall-aware file deadline.
///
/// Built-in chunk workers and guarded flood-wait sleeps call this automatically.
/// Custom `Transport` implementations can call it after completing each chunk.
pub fn note_transfer_progress() {
    let _ = ACTIVE_PROGRESS.try_with(|counter| {
        counter.fetch_add(1, Ordering::AcqRel);
    });
    let _ = ACTIVE_LIMITERS.try_with(|limiters| {
        limiters.upload_activity.fetch_add(1, Ordering::AcqRel);
        limiters.download_activity.fetch_add(1, Ordering::AcqRel);
    });
}

pub(crate) fn note_local_progress() {
    let _ = ACTIVE_PROGRESS.try_with(|counter| {
        counter.fetch_add(1, Ordering::AcqRel);
    });
}

pub(crate) fn note_upload_progress() {
    note_local_progress();
    let _ = ACTIVE_LIMITERS.try_with(|limiters| {
        limiters.upload_activity.fetch_add(1, Ordering::AcqRel);
    });
}

pub(crate) fn note_download_progress() {
    note_local_progress();
    let _ = ACTIVE_LIMITERS.try_with(|limiters| {
        limiters.download_activity.fetch_add(1, Ordering::AcqRel);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn sanitized_clamps_out_of_range_values() {
        let cfg = TransferConfig {
            upload_workers: 0,
            download_workers: 500,
            max_concurrent_transfers: 0,
            part_retries: 99,
            max_flood_wait_seconds: 999,
        }
        .sanitized();
        assert_eq!(cfg.upload_workers, 1);
        assert_eq!(cfg.download_workers, 16);
        assert_eq!(cfg.max_concurrent_transfers, 1);
        assert_eq!(cfg.part_retries, 8);
        assert_eq!(cfg.max_flood_wait_seconds, 120);
    }

    #[tokio::test]
    async fn scope_transfer_propagates_config_and_progress() {
        let counter = Arc::new(AtomicU64::new(0));
        let custom = TransferConfig {
            upload_workers: 12,
            ..Default::default()
        };
        scope_transfer(custom, Arc::clone(&counter), async {
            assert_eq!(current_transfer_config().upload_workers, 12);
            note_transfer_progress();
            note_transfer_progress();
        })
        .await;
        assert_eq!(counter.load(Ordering::Acquire), 2);
        // Outside scope, calls are safe no-ops and return default config.
        note_transfer_progress();
        assert_eq!(current_transfer_config().upload_workers, 8);
        assert!(current_upload_part_semaphore().is_none());
        assert!(current_download_part_semaphore().is_none());
    }

    #[tokio::test]
    async fn scope_transfer_with_limiters_caps_in_flight_parts() {
        let cfg = TransferConfig {
            upload_workers: 2,
            download_workers: 3,
            ..Default::default()
        };
        let limiters = TransferLimiters::new(cfg);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut set = tokio::task::JoinSet::new();
        for i in 0..8 {
            let limiters = limiters.clone();
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            let barrier = Arc::clone(&barrier);
            set.spawn(async move {
                let progress = Arc::new(AtomicU64::new(0));
                scope_transfer_with_limiters(cfg, progress, Some(limiters), async {
                    let up = current_upload_part_semaphore().expect("upload limiter must exist");
                    let _down =
                        current_download_part_semaphore().expect("download limiter must exist");
                    let _permit = up.acquire_owned().await.expect("permit");
                    let now = active.fetch_add(1, Ordering::AcqRel) + 1;
                    peak.fetch_max(now, Ordering::AcqRel);
                    if i < 2 {
                        barrier.wait().await;
                    } else {
                        tokio::task::yield_now().await;
                    }
                    active.fetch_sub(1, Ordering::AcqRel);
                })
                .await;
            });
        }
        while set.join_next().await.is_some() {}
        assert_eq!(peak.load(Ordering::Acquire), 2);
        assert_eq!(limiters.upload.available_permits(), 2);
        assert_eq!(limiters.download.available_permits(), 3);
    }

    #[tokio::test]
    async fn capture_and_scope_propagates_across_spawned_tasks() {
        let cfg = TransferConfig {
            upload_workers: 2,
            download_workers: 3,
            ..Default::default()
        };
        let progress = Arc::new(AtomicU64::new(0));
        let limiters = TransferLimiters::new(cfg);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        scope_transfer_with_limiters(cfg, Arc::clone(&progress), Some(limiters.clone()), async {
            let captured = capture_transfer_scope();
            assert!(captured.is_some());
            let mut set = tokio::task::JoinSet::new();
            for i in 0..6 {
                let scope = captured.clone();
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                let barrier = Arc::clone(&barrier);
                set.spawn(scope_captured(scope, async move {
                    let up = current_upload_part_semaphore()
                        .expect("spawned worker must inherit upload limiter");
                    assert!(current_download_part_semaphore().is_some());
                    assert_eq!(current_transfer_config().upload_workers, 2);
                    let _permit = up.acquire_owned().await.expect("permit");
                    let now = active.fetch_add(1, Ordering::AcqRel) + 1;
                    peak.fetch_max(now, Ordering::AcqRel);
                    if i < 2 {
                        barrier.wait().await;
                    } else {
                        tokio::task::yield_now().await;
                    }
                    note_transfer_progress();
                    active.fetch_sub(1, Ordering::AcqRel);
                }));
            }
            while let Some(res) = set.join_next().await {
                res.expect("worker panicked");
            }
        })
        .await;
        assert_eq!(progress.load(Ordering::Acquire), 6);
        assert_eq!(peak.load(Ordering::Acquire), 2);
        assert_eq!(limiters.upload.available_permits(), 2);
        assert_eq!(limiters.download.available_permits(), 3);
    }

    #[tokio::test]
    async fn shared_limiter_activity_advances_across_scoped_tasks() {
        let cfg = TransferConfig::default();
        let limiters = TransferLimiters::new(cfg);
        assert_eq!(limiters.activity_count(), 0);
        let p1 = Arc::new(AtomicU64::new(0));
        let p2 = Arc::new(AtomicU64::new(0));
        scope_transfer_with_limiters(cfg, Arc::clone(&p1), Some(limiters.clone()), async {
            note_transfer_progress();
            note_transfer_progress();
        })
        .await;
        assert_eq!(p1.load(Ordering::Acquire), 2);
        assert_eq!(p2.load(Ordering::Acquire), 0);
        assert_eq!(limiters.upload_activity_count(), 2);
        assert_eq!(limiters.download_activity_count(), 2);
        assert_eq!(limiters.activity_count(), 4);
        scope_transfer_with_limiters(cfg, Arc::clone(&p2), Some(limiters.clone()), async {
            note_transfer_progress();
        })
        .await;
        assert_eq!(p2.load(Ordering::Acquire), 1);
        assert_eq!(limiters.upload_activity_count(), 3);
        assert_eq!(limiters.download_activity_count(), 3);
        assert_eq!(limiters.activity_count(), 6);
    }
}
