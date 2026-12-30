use crate::ingress::{
    ledger::{Ledger, live_encrypted_meta},
    rate_limit::{WARN_RATE_LIMIT_SECS, WarnRateState, monotonic_secs_now},
};

pub(super) fn log_ledger_shape(
    rate: &mut WarnRateState,
    event: &'static str,
    ledger: &Ledger,
    ledger_bytes: usize,
) {
    let emit_warn = rate.allow_ledger_shape(monotonic_secs_now(), ledger_bytes);
    if !emit_warn && !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let checkpoint_bytes = ledger.checkpoint.as_ref().map_or(0, |c| c.as_bytes().len());
    let (entries, gap_updates, getting_diff) = ledger
        .checkpoint
        .as_ref()
        .and_then(|c| {
            grammers_session::updates::MessageBoxes::from_durable_checkpoint(c.as_bytes()).ok()
        })
        .map_or((0, 0, 0), |m| m.durable_shape());
    if emit_warn {
        tracing::warn!(
            event,
            batches = ledger.batches.len(),
            checkpoint_bytes,
            ledger_bytes,
            entries,
            gap_updates,
            getting_diff,
            "DurableIngress ledger shape"
        );
    } else {
        tracing::debug!(
            event,
            batches = ledger.batches.len(),
            checkpoint_bytes,
            ledger_bytes,
            entries,
            gap_updates,
            getting_diff,
            "DurableIngress ledger shape"
        );
    }
}

#[cold]
#[inline(never)]
pub(super) fn warn_unmaterialized_live_encrypted(before: &[u8], after: &[u8], envelope: &[u8]) {
    let Ok(live) = grammers_session::updates::durable::decode_live(envelope) else {
        return;
    };
    let Some((incoming_qts, incoming_seq_start, incoming_seq)) = live_encrypted_meta(&live) else {
        return;
    };
    let before_box = grammers_session::updates::MessageBoxes::from_durable_checkpoint(before).ok();
    let before_state = before_box.as_ref().map(|m| m.session_state());
    let before_qts = before_state.as_ref().map_or(0, |s| s.qts);
    let before_seq = before_state.as_ref().map_or(0, |s| s.seq);
    let after_box = grammers_session::updates::MessageBoxes::from_durable_checkpoint(after).ok();
    let after_qts = after_box.as_ref().map_or(0, |m| m.session_state().qts);
    let has_secondary_gap = after_box
        .as_ref()
        .is_some_and(grammers_session::updates::MessageBoxes::has_secondary_gap);
    let getting_diff_secondary = after_box
        .as_ref()
        .is_some_and(grammers_session::updates::MessageBoxes::getting_diff_secondary);
    let getting_diff_total = after_box.as_ref().map_or(0, |m| m.durable_shape().2);
    tracing::warn!(
        incoming_qts,
        before_qts,
        after_qts,
        before_seq,
        incoming_seq_start,
        incoming_seq,
        has_secondary_gap,
        getting_diff_secondary,
        getting_diff_total,
        "DurableIngress live encrypted message yielded no immediate output"
    );
}

#[cold]
#[inline(never)]
pub(super) fn warn_deferred_or_retired_encrypted(rate: &mut WarnRateState, reason: &'static str) {
    if rate.allow_interval(reason, monotonic_secs_now(), WARN_RATE_LIMIT_SECS) {
        tracing::warn!(
            reason,
            "DurableIngress deferred or retired encrypted message row"
        );
    } else {
        tracing::debug!(
            reason,
            "DurableIngress deferred or retired encrypted message row"
        );
    }
}
