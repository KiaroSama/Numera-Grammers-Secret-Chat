//! Lightweight zero-dependency monotonic rate limiters for noisy `WARN` diagnostics.
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub(crate) const WARN_RATE_LIMIT_SECS: u64 = 60;
const LEDGER_GROWTH_LOG_STEP_BYTES: usize = 256 * 1024;

pub(crate) fn monotonic_secs_now() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    // Add 1 so 0 stays an unambiguous "never emitted" sentinel.
    EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_secs()
        .saturating_add(1)
}

pub(crate) fn allow_atomic_interval(last: &AtomicU64, now_secs: u64, interval: u64) -> bool {
    let prev = last.load(Ordering::Relaxed);
    if prev != 0 && now_secs.saturating_sub(prev) < interval {
        return false;
    }
    last.compare_exchange(prev, now_secs, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
}

#[derive(Default)]
pub(crate) struct WarnRateState {
    last_ledger_shape_secs: u64,
    last_ledger_shape_bytes: usize,
    last_deferred_by_reason: BTreeMap<&'static str, u64>,
}

impl WarnRateState {
    pub(crate) fn allow_interval(
        &mut self,
        reason: &'static str,
        now_secs: u64,
        interval: u64,
    ) -> bool {
        let entry = self.last_deferred_by_reason.entry(reason).or_insert(0);
        if *entry != 0 && now_secs.saturating_sub(*entry) < interval {
            return false;
        }
        *entry = now_secs;
        true
    }

    pub(crate) fn allow_ledger_shape(&mut self, now_secs: u64, ledger_bytes: usize) -> bool {
        let prev_bytes = self.last_ledger_shape_bytes;
        // Track shrinkage so post-compaction regrowth triggers an alert again.
        if ledger_bytes < prev_bytes {
            self.last_ledger_shape_bytes = ledger_bytes;
        }
        let baseline = self.last_ledger_shape_bytes;
        let grew = prev_bytes == 0
            || ledger_bytes.saturating_sub(baseline) >= LEDGER_GROWTH_LOG_STEP_BYTES;
        let timed = self.last_ledger_shape_secs == 0
            || now_secs.saturating_sub(self.last_ledger_shape_secs) >= WARN_RATE_LIMIT_SECS;
        if grew || timed {
            self.last_ledger_shape_secs = now_secs;
            self.last_ledger_shape_bytes = ledger_bytes;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limits_warn_interval_and_ledger_growth() {
        let mut state = WarnRateState::default();
        assert!(state.allow_interval("paused", 100, 60));
        assert!(!state.allow_interval("paused", 120, 60));
        // Distinct reasons are isolated.
        assert!(state.allow_interval("tombstone", 120, 60));
        assert!(state.allow_interval("paused", 160, 60));

        assert!(state.allow_ledger_shape(100, 1_000_000));
        assert!(!state.allow_ledger_shape(110, 1_100_000));
        assert!(state.allow_ledger_shape(115, 1_300_000));
        assert!(!state.allow_ledger_shape(130, 1_300_000));
        // Shrink then regrow past LEDGER_GROWTH_LOG_STEP_BYTES alerts immediately.
        assert!(!state.allow_ledger_shape(135, 200_000));
        assert!(state.allow_ledger_shape(140, 500_000));
        assert!(state.allow_ledger_shape(200, 500_000));
    }

    #[test]
    fn monotonic_and_atomic_interval_handle_edges_and_contention() {
        assert!(monotonic_secs_now() >= 1);
        let last = AtomicU64::new(0);
        assert!(allow_atomic_interval(&last, 50, 0));
        assert!(allow_atomic_interval(&last, 50, 0));
        assert!(!allow_atomic_interval(&last, 50, 60));
        assert!(!allow_atomic_interval(&last, 109, 60));
        assert!(allow_atomic_interval(&last, 110, 60));

        let shared = std::sync::Arc::new(AtomicU64::new(0));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let s = std::sync::Arc::clone(&shared);
                let b = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    usize::from(allow_atomic_interval(&s, 200, 60))
                })
            })
            .collect();
        let winners: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(winners, 1);
    }
}
