use super::*;

#[test]
fn ledger_shape_and_deferred_diagnostics_exercise_warn_and_suppressed_paths() {
    let mut rate = super::super::rate_limit::WarnRateState::default();
    let ledger = Ledger::default();
    // First call emits WARN, second immediate call at same size hits suppressed branch.
    log_ledger_shape(&mut rate, "test_open", &ledger, 1_000_000);
    log_ledger_shape(&mut rate, "test_repeat", &ledger, 1_050_000);
    // Distinct deferred reasons emit independently; repeat same reason hits suppressed branch.
    warn_deferred_or_retired_encrypted(&mut rate, "paused_chat");
    warn_deferred_or_retired_encrypted(&mut rate, "paused_chat");
    warn_deferred_or_retired_encrypted(&mut rate, "tombstoned_chat");
    // Unmaterialized live encrypted safely skips malformed envelope bytes.
    warn_unmaterialized_live_encrypted(b"", b"", b"not-a-live-envelope");
    let valid_live = grammers_session::updates::durable::encode_live(
        &grammers_session::updates::UpdatesLike::Updates(
            grammers_tl_types::enums::Updates::TooLong,
        ),
    )
    .unwrap();
    warn_unmaterialized_live_encrypted(b"", b"", &valid_live);
}
