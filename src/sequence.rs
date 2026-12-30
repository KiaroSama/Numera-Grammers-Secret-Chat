//! In-order receive, gap recovery, mirrored counters and exact-byte resends.
use crate::{
    chat::{Chat, Envelope, Outgoing},
    error::{Error, Result},
    types::DecryptedMessageLayer,
};
pub const MAX_RESEND_COUNT: i32 = 1000;
/// Match the checkpoint limit so accepted gap bodies can be persisted.
pub const MAX_GAP_BYTES: usize = crate::protocol::MAX_PENDING_FRAME_BYTES;
/// Counters count accepted frames, so the terminal count is one past the last raw index.
pub const MAX_SEQUENCE_COUNT: i32 = i32::MAX / 2 + 1;
pub struct Accepted {
    pub ready: Vec<(i32, Envelope)>,
    pub resend: Option<(i32, i32)>,
    pub acknowledged: Vec<i64>,
}
fn check_order(chat: &Chat, wrapper: &DecryptedMessageLayer) -> Result<()> {
    let peer_in = wrapper.in_seq_no / 2;
    if peer_in < chat.peer_in_seq_no
        || peer_in > chat.out_seq_no
        || wrapper.layer < chat.wrapper_layer
    {
        return Err(Error::Sequence);
    }
    Ok(())
}
pub fn preflight(chat: &Chat, wrapper: &DecryptedMessageLayer) -> Result<bool> {
    preflight_header(
        chat,
        &crate::framing::Header {
            layer: wrapper.layer,
            in_seq_no: wrapper.in_seq_no,
            out_seq_no: wrapper.out_seq_no,
            body_offset: 0,
        },
    )
}
pub fn preflight_header(chat: &Chat, wrapper: &crate::framing::Header) -> Result<bool> {
    if wrapper.in_seq_no < 0
        || wrapper.out_seq_no < 0
        || wrapper.in_seq_no % 2 != i32::from(chat.is_outbound)
        || wrapper.out_seq_no % 2 != i32::from(!chat.is_outbound)
    {
        return Err(Error::Sequence);
    }
    let raw = wrapper.out_seq_no / 2;
    if raw < chat.in_seq_no || chat.gaps.contains_key(&raw) {
        return Ok(false);
    }
    if wrapper.in_seq_no / 2 < chat.peer_in_seq_no
        || wrapper.in_seq_no / 2 > chat.out_seq_no
        || wrapper.layer < chat.wrapper_layer
    {
        return Err(Error::Sequence);
    }
    if raw - chat.in_seq_no > MAX_RESEND_COUNT
        || (raw > chat.in_seq_no && chat.gaps.len() >= MAX_RESEND_COUNT as usize)
    {
        return Err(Error::Sequence);
    }
    // Gaps are ordered by sequence, not arrival. Validate both neighbors before
    // any immediate Resend action can schedule another transmission.
    if let Some((_, preceding)) = chat.gaps.range(..raw).next_back() {
        let preceding = crate::framing::inspect_header(&preceding.body)?;
        if preceding.in_seq_no > wrapper.in_seq_no || preceding.layer > wrapper.layer {
            return Err(Error::Sequence);
        }
    }
    if let Some((_, following)) = chat.gaps.range(raw..).next() {
        let following = crate::framing::inspect_header(&following.body)?;
        if wrapper.in_seq_no > following.in_seq_no || wrapper.layer > following.layer {
            return Err(Error::Sequence);
        }
    }
    Ok(true)
}
pub(crate) fn validate_pending(chat: &Chat) -> Result<()> {
    if !gap_bytes_fit(chat, 0) {
        return Err(Error::Sequence);
    }
    let mut acknowledged = chat.peer_in_seq_no;
    let mut layer = chat.wrapper_layer;
    for envelope in chat.gaps.values() {
        let header = crate::framing::inspect_header(&envelope.body)?;
        let next = header.in_seq_no / 2;
        if next < acknowledged || next > chat.out_seq_no || header.layer < layer {
            return Err(Error::Sequence);
        }
        acknowledged = next;
        layer = header.layer;
    }
    Ok(())
}
fn gap_bytes_fit(chat: &Chat, incoming: usize) -> bool {
    chat.gaps
        .values()
        .try_fold(incoming, |used, entry| {
            used.checked_add(entry.body.len())
                .filter(|&total| total <= MAX_GAP_BYTES)
        })
        .is_some_and(|total| total <= MAX_GAP_BYTES)
}

pub fn accept(chat: &mut Chat, envelope: Envelope) -> Result<Accepted> {
    let mut result = Accepted {
        ready: Vec::new(),
        resend: None,
        acknowledged: Vec::new(),
    };
    let header = crate::framing::inspect_header(&envelope.body)?;
    if !preflight_header(chat, &header)? {
        return Ok(result);
    }
    let raw = header.out_seq_no / 2;
    if raw > chat.in_seq_no && !gap_bytes_fit(chat, envelope.body.len()) {
        return Err(Error::Sequence);
    }
    let wrapper = crate::framing::unwrap(&envelope.body)?;
    chat.capability_layer = chat.capability_layer.max(wrapper.layer);
    if raw > chat.in_seq_no {
        chat.gaps.insert(raw, envelope);
        if chat.gap_end.is_none() {
            chat.gap_end = Some(raw);
            result.resend = Some((
                2 * chat.in_seq_no + wrapper.out_seq_no % 2,
                wrapper.out_seq_no - 2,
            ));
            chat.resend_due = result.resend;
        }
        return Ok(result);
    }
    // Validate every queued frame in the contiguous chain before mutating chat state.
    let mut probe_in = chat.in_seq_no;
    let mut staged: Vec<(i32, Envelope, crate::types::DecryptedMessageLayer)> = Vec::new();
    let mut next_env = Some(envelope);
    while let Some(env) = next_env {
        let w = crate::framing::unwrap(&env.body)?;
        check_order(chat, &w)?;
        let next_in = probe_in
            .checked_add(1)
            .filter(|n| *n <= MAX_SEQUENCE_COUNT)
            .ok_or(Error::Sequence)?;
        let seq = probe_in;
        probe_in = next_in;
        staged.push((seq, env, w));
        next_env = chat.gaps.get(&probe_in).cloned();
    }
    for (sequence, envelope, wrapper) in staged {
        chat.peer_in_seq_no = wrapper.in_seq_no / 2;
        chat.wrapper_layer = wrapper.layer;
        chat.in_seq_no = sequence + 1;
        chat.gaps.remove(&chat.in_seq_no);
        chat.gap_key_fingerprints.remove(&chat.in_seq_no);
        result.ready.push((sequence, envelope));
    }
    if chat.gaps.is_empty() {
        chat.gap_end = None;
        chat.resend_due = None;
    } else if chat.gap_end.is_none_or(|end| chat.in_seq_no >= end) {
        let end = *chat.gaps.first_key_value().ok_or(Error::Sequence)?.0;
        chat.gap_end = Some(end);
        result.resend = Some((
            2 * chat.in_seq_no + wrapper.out_seq_no % 2,
            2 * (end - 1) + wrapper.out_seq_no % 2,
        ));
        chat.resend_due = result.resend;
    }
    Ok(result)
}
pub fn answer_resend(chat: &Chat, start: i32, end: i32) -> Result<Vec<Outgoing>> {
    let parity = i32::from(chat.is_outbound);
    if start < 0
        || end < start
        || start % 2 != parity
        || end % 2 != parity
        || (end - start) / 2 + 1 > MAX_RESEND_COUNT
    {
        return Err(Error::ResendUnavailable);
    }
    (start..=end)
        .step_by(2)
        .map(|seq| {
            chat.outbox
                .get(&seq)
                .cloned()
                .ok_or(Error::ResendUnavailable)
        })
        .collect()
}
