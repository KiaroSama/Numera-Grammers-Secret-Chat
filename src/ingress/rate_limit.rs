//! Lightweight zero-dependency atomic rate limiters for noisy `WARN` diagnostics.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const WARN_RATE_LIMIT_SECS: u64 = 60;
const LEDGER_GROWTH_LOG_STEP_BYTES: usize = 256 * 1024;

pub(crate) fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().max(1))
}

pub(crate) fn allow_warn_interval(last: &AtomicU64, now_secs: u64, interval: u64) -> bool {
    let prev = last.load(Ordering::Relaxed);
    if prev != 0 && now_secs.saturating_sub(prev) < interval {
        return false;
    }
    last.compare_exchange(prev, now_secs, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
}

pub(crate) fn allow_ledger_shape_warn(
    last_secs: &AtomicU64,
    last_bytes: &AtomicUsize,
    now_secs: u64,
    ledger_bytes: usize,
) -> bool {
    let prev_bytes = last_bytes.load(Ordering::Relaxed);
    let grew =
        prev_bytes == 0 || ledger_bytes.saturating_sub(prev_bytes) >= LEDGER_GROWTH_LOG_STEP_BYTES;
    if grew || allow_warn_interval(last_secs, now_secs, WARN_RATE_LIMIT_SECS) {
        last_secs.store(now_secs, Ordering::Release);
        last_bytes.store(ledger_bytes, Ordering::Release);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limits_warn_interval_and_ledger_growth() {
        let last = AtomicU64::new(0);
        assert!(allow_warn_interval(&last, 100, 60));
        assert!(!allow_warn_interval(&last, 120, 60));
        assert!(allow_warn_interval(&last, 160, 60));

        let last_secs = AtomicU64::new(0);
        let last_bytes = AtomicUsize::new(0);
        assert!(allow_ledger_shape_warn(
            &last_secs,
            &last_bytes,
            100,
            1_000_000
        ));
        assert!(!allow_ledger_shape_warn(
            &last_secs,
            &last_bytes,
            110,
            1_100_000
        ));
        assert!(allow_ledger_shape_warn(
            &last_secs,
            &last_bytes,
            115,
            1_300_000
        ));
        assert!(!allow_ledger_shape_warn(
            &last_secs,
            &last_bytes,
            130,
            1_300_000
        ));
        assert!(allow_ledger_shape_warn(
            &last_secs,
            &last_bytes,
            180,
            1_300_000
        ));
    }
}
