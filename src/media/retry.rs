//! Bounded retries and guarded `FLOOD_WAIT` handling for media part RPCs.
use super::{
    config::{TransferConfig, note_transfer_progress},
    transfer::TransferGuard,
};
use crate::error::{Error, Result};
use grammers_client::InvocationError;
use std::{future::Future, time::Duration};

const MAX_FLOOD_WAITS_PER_PART: usize = 3;
const SLEEP_SLICE: Duration = Duration::from_millis(250);
const RETRY_BACKOFF_MS: [u64; 3] = [200, 600, 1500];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferRetry {
    FloodWait(Duration),
    Transient,
    Fatal,
}

pub(crate) fn classify_transfer_error(
    error: &InvocationError,
    max_flood_wait_seconds: u64,
) -> TransferRetry {
    match error {
        InvocationError::Rpc(rpc)
            if rpc.name == "FLOOD_WAIT" || rpc.name == "FLOOD_PREMIUM_WAIT" =>
        {
            if max_flood_wait_seconds == 0 {
                return TransferRetry::Fatal;
            }
            let wait = u64::from(rpc.value.unwrap_or(1)).max(1);
            if wait > max_flood_wait_seconds {
                return TransferRetry::Fatal;
            }
            TransferRetry::FloodWait(Duration::from_secs(wait))
        }
        InvocationError::Rpc(rpc)
            if rpc.code >= 500 || rpc.name == "TIMEOUT" || rpc.name == "RPC_CALL_FAIL" =>
        {
            TransferRetry::Transient
        }
        InvocationError::Dropped(_) | InvocationError::Io(_) => TransferRetry::Transient,
        _ => TransferRetry::Fatal,
    }
}

pub(crate) async fn sleep_guarded(duration: Duration, guard: &TransferGuard) -> Result<()> {
    let mut remaining = duration;
    while !remaining.is_zero() {
        guard()?;
        let step = remaining.min(SLEEP_SLICE);
        tokio::time::sleep(step).await;
        remaining = remaining.saturating_sub(step);
        note_transfer_progress();
    }
    guard()
}

fn backoff_for(attempt: usize) -> Duration {
    let idx = attempt.min(RETRY_BACKOFF_MS.len() - 1);
    Duration::from_millis(RETRY_BACKOFF_MS[idx])
}

#[cold]
fn log_transfer_failure(
    reason: &'static str,
    code: Option<i32>,
    name: Option<&str>,
    retries: usize,
    flood_waits: usize,
) {
    tracing::warn!(
        reason,
        rpc_code = ?code,
        rpc_name = ?name,
        retries,
        flood_waits,
        "secret media part transfer failed"
    );
}

/// Retry a single part RPC on `FLOOD_WAIT`, transient transport errors, or `false` replies.
pub(crate) async fn invoke_part_with_retry<T, F, Fut>(
    guard: &TransferGuard,
    config: TransferConfig,
    mut op: F,
    is_accepted: impl Fn(&T) -> bool,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = std::result::Result<T, InvocationError>>,
{
    let config = config.sanitized();
    let mut retries = 0usize;
    let mut flood_waits = 0usize;
    loop {
        guard()?;
        match op().await {
            Ok(value) => {
                guard()?;
                if is_accepted(&value) {
                    note_transfer_progress();
                    return Ok(value);
                }
                if retries >= config.part_retries {
                    log_transfer_failure("rejected_false", None, None, retries, flood_waits);
                    return Err(Error::Transport);
                }
                let delay = backoff_for(retries);
                retries += 1;
                sleep_guarded(delay, guard).await?;
            }
            Err(error) => {
                guard()?;
                match classify_transfer_error(&error, config.max_flood_wait_seconds) {
                    TransferRetry::FloodWait(wait) if flood_waits < MAX_FLOOD_WAITS_PER_PART => {
                        flood_waits += 1;
                        sleep_guarded(wait, guard).await?;
                    }
                    TransferRetry::Transient if retries < config.part_retries => {
                        let delay = backoff_for(retries);
                        retries += 1;
                        sleep_guarded(delay, guard).await?;
                    }
                    kind => {
                        let (reason, code, name) = match (&error, kind) {
                            (InvocationError::Rpc(rpc), TransferRetry::FloodWait(_)) => (
                                "flood_wait_exhausted",
                                Some(rpc.code),
                                Some(rpc.name.as_str()),
                            ),
                            (InvocationError::Rpc(rpc), TransferRetry::Transient) => (
                                "rpc_transient_exhausted",
                                Some(rpc.code),
                                Some(rpc.name.as_str()),
                            ),
                            (InvocationError::Rpc(rpc), TransferRetry::Fatal) => {
                                ("rpc_fatal", Some(rpc.code), Some(rpc.name.as_str()))
                            }
                            (InvocationError::Dropped(_), _) => ("dropped_exhausted", None, None),
                            (InvocationError::Io(_), _) => ("io_exhausted", None, None),
                            (_, _) => ("transport_fatal", None, None),
                        };
                        log_transfer_failure(reason, code, name, retries, flood_waits);
                        return Err(Error::Transport);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_mtsender::RpcError;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn rpc(code: i32, name: &str, value: Option<u32>) -> InvocationError {
        InvocationError::Rpc(RpcError {
            code,
            name: name.to_owned(),
            value,
            caused_by: None,
        })
    }

    #[test]
    fn classifies_flood_transient_and_fatal_errors() {
        assert_eq!(
            classify_transfer_error(&rpc(420, "FLOOD_WAIT", Some(5)), 30),
            TransferRetry::FloodWait(Duration::from_secs(5))
        );
        assert_eq!(
            classify_transfer_error(&rpc(420, "FLOOD_PREMIUM_WAIT", Some(999)), 30),
            TransferRetry::Fatal
        );
        assert_eq!(
            classify_transfer_error(&rpc(420, "FLOOD_WAIT", Some(2)), 0),
            TransferRetry::Fatal
        );
        assert_eq!(
            classify_transfer_error(&rpc(500, "INTERNAL", None), 30),
            TransferRetry::Transient
        );
        assert_eq!(
            classify_transfer_error(&rpc(400, "TIMEOUT", None), 30),
            TransferRetry::Transient
        );
        assert_eq!(
            classify_transfer_error(&InvocationError::Dropped("dropped"), 30),
            TransferRetry::Transient
        );
        assert_eq!(
            classify_transfer_error(&rpc(400, "FILE_ID_INVALID", None), 30),
            TransferRetry::Fatal
        );
    }

    #[tokio::test(start_paused = true)]
    async fn retries_transient_and_false_then_succeeds() {
        let calls = Arc::new(AtomicUsize::new(0));
        let guard: TransferGuard = Arc::new(|| Ok(()));
        let cfg = TransferConfig {
            part_retries: 2,
            ..Default::default()
        };
        let c = Arc::clone(&calls);
        let ok = invoke_part_with_retry(
            &guard,
            cfg,
            move || {
                let n = c.fetch_add(1, Ordering::AcqRel);
                async move {
                    match n {
                        0 => Err(InvocationError::Dropped("dropped")),
                        1 => Ok(false),
                        _ => Ok(true),
                    }
                }
            },
            |accepted| *accepted,
        )
        .await
        .expect("third attempt should succeed");
        assert!(ok);
        assert_eq!(calls.load(Ordering::Acquire), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn guard_aborts_flood_wait_sleep_promptly() {
        let flag = Arc::new(AtomicUsize::new(0));
        let f = Arc::clone(&flag);
        let guard: TransferGuard = Arc::new(move || {
            if f.fetch_add(1, Ordering::AcqRel) >= 2 {
                Err(Error::Authorization)
            } else {
                Ok(())
            }
        });
        let start = tokio::time::Instant::now();
        let err = sleep_guarded(Duration::from_secs(10), &guard)
            .await
            .expect_err("guard must abort sleep");
        assert!(matches!(err, Error::Authorization));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn flood_wait_recovers_and_exhausts_after_cap() {
        let guard: TransferGuard = Arc::new(|| Ok(()));
        let cfg = TransferConfig {
            part_retries: 0,
            max_flood_wait_seconds: 10,
            ..Default::default()
        };
        let progress = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let ok = crate::media::config::scope_transfer(
            cfg,
            Arc::clone(&progress),
            invoke_part_with_retry(
                &guard,
                cfg,
                move || {
                    let n = c.fetch_add(1, Ordering::AcqRel);
                    async move {
                        if n < 3 {
                            Err(rpc(420, "FLOOD_WAIT", Some(1)))
                        } else {
                            Ok(true)
                        }
                    }
                },
                |v| *v,
            ),
        )
        .await
        .expect("3 flood waits should recover");
        assert!(ok);
        assert_eq!(calls.load(Ordering::Acquire), 4);
        assert!(progress.load(Ordering::Acquire) > 1);

        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let err = invoke_part_with_retry(
            &guard,
            cfg,
            move || {
                c.fetch_add(1, Ordering::AcqRel);
                async { Err::<bool, _>(rpc(420, "FLOOD_WAIT", Some(1))) }
            },
            |v| *v,
        )
        .await
        .expect_err("4th flood wait must exhaust");
        assert_eq!(err, Error::Transport);
        assert_eq!(calls.load(Ordering::Acquire), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn exhausts_retries_across_false_rpc_dropped_io_and_bails_on_fatal() {
        let guard: TransferGuard = Arc::new(|| Ok(()));
        let cfg = TransferConfig {
            part_retries: 2,
            ..Default::default()
        };

        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let err = invoke_part_with_retry(
            &guard,
            cfg,
            move || {
                c.fetch_add(1, Ordering::AcqRel);
                async { Ok::<bool, InvocationError>(false) }
            },
            |v| *v,
        )
        .await
        .unwrap_err();
        assert_eq!(err, Error::Transport);
        assert_eq!(calls.load(Ordering::Acquire), 3);

        for make_err in [
            || rpc(500, "INTERNAL", None),
            || rpc(400, "TIMEOUT", None),
            || InvocationError::Dropped("dropped"),
            || InvocationError::Io(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe")),
        ] {
            let calls = Arc::new(AtomicUsize::new(0));
            let c = Arc::clone(&calls);
            let err = invoke_part_with_retry(
                &guard,
                cfg,
                move || {
                    c.fetch_add(1, Ordering::AcqRel);
                    let e = make_err();
                    async move { Err::<bool, _>(e) }
                },
                |v| *v,
            )
            .await
            .unwrap_err();
            assert_eq!(err, Error::Transport);
            assert_eq!(calls.load(Ordering::Acquire), 3);
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let err = invoke_part_with_retry(
            &guard,
            cfg,
            move || {
                c.fetch_add(1, Ordering::AcqRel);
                async { Err::<bool, _>(rpc(400, "FILE_ID_INVALID", None)) }
            },
            |v| *v,
        )
        .await
        .unwrap_err();
        assert_eq!(err, Error::Transport);
        assert_eq!(calls.load(Ordering::Acquire), 1);
    }
}
