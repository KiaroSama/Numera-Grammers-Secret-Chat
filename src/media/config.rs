//! Transfer concurrency limits and stall-aware progress tracking.
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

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

tokio::task_local! {
    static ACTIVE_CONFIG: TransferConfig;
    static ACTIVE_PROGRESS: Arc<AtomicU64>;
}

pub(crate) fn current_transfer_config() -> TransferConfig {
    ACTIVE_CONFIG
        .try_with(|cfg| *cfg)
        .unwrap_or_default()
        .sanitized()
}

pub(crate) async fn scope_transfer<F: Future>(
    config: TransferConfig,
    progress: Arc<AtomicU64>,
    future: F,
) -> F::Output {
    ACTIVE_CONFIG
        .scope(config.sanitized(), ACTIVE_PROGRESS.scope(progress, future))
        .await
}

/// Record forward transfer progress for the enclosing stall-aware file deadline.
///
/// Built-in chunk workers and guarded flood-wait sleeps call this automatically.
/// Custom `Transport` implementations can call it after completing each chunk.
pub fn note_transfer_progress() {
    let _ = ACTIVE_PROGRESS.try_with(|counter| {
        counter.fetch_add(1, Ordering::AcqRel);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
