//! Typed receive sequencing; snapshots retain their legacy JSON boundary.
use super::{helpers::constructor_name, *};
use crate::{
    Serializable,
    enums::{DecryptedMessage as Message, DecryptedMessageAction as Action},
    error::Error,
    framing::{self, Header},
};
use zeroize::Zeroizing;

#[derive(Clone)]
pub(super) struct PendingFrame {
    pub(super) body: Zeroizing<Vec<u8>>,
    header: Header,
}

impl PendingFrame {
    pub(super) fn new(body: Zeroizing<Vec<u8>>) -> Result<Self, &'static str> {
        let header = framing::inspect_header_with_reason(&body)?;
        Ok(Self { body, header })
    }
}

fn accepted_message(
    wrapper: crate::types::DecryptedMessageLayer,
) -> crate::error::Result<AcceptedMessage> {
    let raw_inner_bytes = wrapper.message.to_bytes();
    let id = raw_inner_bytes
        .get(..4)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(Error::InnerMessageRejected)?;
    let (random_id, text, action) = match wrapper.message {
        Message::Message(message) => (message.random_id, Some(message.message), None),
        Message::Legacy36b091de(message) => (message.random_id, Some(message.message), None),
        Message::Legacy204d3878(message) => (message.random_id, Some(message.message), None),
        Message::Legacy1f814f1f(message) => (message.random_id, Some(message.message), None),
        Message::Service(message) => (message.random_id, None, Some(message.action)),
        Message::ServiceLegacyaa48327d(message) => (message.random_id, None, Some(message.action)),
    };
    Ok(AcceptedMessage {
        layer: i64::from(wrapper.layer),
        in_seq_no: i64::from(wrapper.in_seq_no),
        out_seq_no: i64::from(wrapper.out_seq_no),
        message_type: constructor_name(u64::from(id)),
        text,
        raw_inner_bytes,
        random_id,
        action: action
            .map(|value| crate::ported::schema_secret_tl::decode_action(&value.to_bytes()))
            .transpose()?,
    })
}

fn check_order(header: Header, peer_in: i64, out: i64, layer: i64) -> Result<(), &'static str> {
    let peer = i64::from(header.in_seq_no / 2);
    if peer < peer_in {
        Err("the peer's echo of this side's counter went backwards")
    } else if peer > out {
        Err("the peer claims to have seen a message this side has not sent")
    } else if i64::from(header.layer) < layer {
        Err("the peer encoded below the layer it had already used")
    } else {
        Ok(())
    }
}

pub(crate) fn check_sequence_neighbors(
    before: (i64, i64),
    after: (i64, i64),
) -> Result<(), &'static str> {
    if before.0 > after.0 {
        Err("the peer's counter contradicts a buffered neighboring message")
    } else if before.1 > after.1 {
        Err("the wrapper layer contradicts a buffered neighboring message")
    } else {
        Ok(())
    }
}

pub(crate) fn sequence_gap_fits(current: i64, next: i64, pending: usize) -> bool {
    let window = crate::sequence::MAX_RESEND_COUNT;
    i128::from(next) - i128::from(current) <= i128::from(window)
        && (next <= current || pending < window as usize)
}

impl SecretChat {
    fn preflight_incoming(
        &self,
        header: Header,
        sequence: i64,
        bytes: usize,
    ) -> Result<(), &'static str> {
        check_order(
            header,
            self.peer_in_seq_no,
            self.out_seq_no,
            self.wrapper_layer,
        )?;
        let order = |frame: Header| (i64::from(frame.in_seq_no), i64::from(frame.layer));
        if let Some((_, before)) = self.pending_frames.range(..sequence).next_back() {
            check_sequence_neighbors(order(before.header), order(header))?;
        }
        if let Some((_, after)) = self.pending_frames.range(sequence..).next() {
            check_sequence_neighbors(order(header), order(after.header))?;
        }
        if !sequence_gap_fits(self.in_seq_no, sequence, self.pending_frames.len()) {
            return Err("the incoming gap exceeds the supported recovery window");
        }
        if sequence > self.in_seq_no
            && self
                .pending_frames
                .values()
                .fold(bytes, |sum, frame| sum.saturating_add(frame.body.len()))
                > MAX_PENDING_FRAME_BYTES
        {
            return Err("the incoming gap exceeds the local byte limit");
        }
        Ok(())
    }

    /// Accept a frame and return every message whose preceding gap has closed.
    /// Authenticated queued messages and replays return an empty batch.
    pub fn receive_encrypted_frames(
        &mut self,
        frame: &[u8],
    ) -> Result<Vec<AcceptedMessage>, SecretChatError> {
        if self.state == ChatState::Closed {
            return Err(SecretChatError::ChatClosed {
                chat_id: self.chat_id,
                reason: "chat is closed".into(),
            });
        }
        let chat_id = self.chat_id;
        let rejected = |reason: &str| SecretChatError::MessageRejected {
            chat_id: Some(chat_id),
            reason: reason.into(),
        };
        if frame.len() > MAX_ENCRYPTED_FRAME_LEN {
            return Err(rejected("the encrypted frame exceeds the local size limit"));
        }
        if self.active_key.is_none() {
            return Err(SecretChatError::ChatNotReady {
                chat_id,
                state: format!("{:?}", self.state).to_lowercase(),
            });
        }
        let (key_slot, key_bytes) = self.select_receiving_key(frame)?;
        let body = Zeroizing::new(decrypt_frame(&*key_bytes, frame, self.in_x())?);
        let fingerprint = key_fingerprint(&*key_bytes)?;
        if self.authenticated_replay(&body, fingerprint)? {
            return Ok(Vec::new());
        }
        let mut pending = PendingFrame::new(body).map_err(rejected)?;
        let mut wrapper = match framing::unwrap(&pending.body) {
            Ok(wrapper) => wrapper,
            Err(error) => {
                if error == Error::InnerMessageRejected {
                    self.close();
                }
                return Err(rejected("the message could not be parsed"));
            }
        };
        let header = pending.header;
        let sequence = i64::from(header.out_seq_no / 2);
        if let Err(reason) = self.preflight_incoming(header, sequence, pending.body.len()) {
            self.close();
            return Err(rejected(reason));
        }
        let action = match &mut wrapper.message {
            Message::Service(message) => Some(&mut message.action),
            Message::ServiceLegacyaa48327d(message) => Some(&mut message.action),
            _ => None,
        };
        let cutover =
            match self.received_key_cutover(sequence, fingerprint, key_slot, action.as_deref()) {
                Ok(cutover) => cutover,
                Err(error) => {
                    self.close();
                    return Err(error);
                }
            };
        let mut announced = self.negotiated_layer.max(i64::from(header.layer));
        let immediate = match action {
            Some(Action::NotifyLayer(layer)) => {
                if layer.layer < 0 {
                    self.close();
                    return Err(rejected("negative peer layer announcement"));
                }
                announced = announced.max(i64::from(layer.layer));
                None
            }
            Some(action @ Action::Resend(_)) => {
                let value = crate::ported::schema_secret_tl::decode_action(&action.to_bytes())
                    .map_err(|_| rejected("invalid authenticated resend action"))?;
                *action = Action::Noop;
                Some(value)
            }
            _ => None,
        };

        // Pre-validate key adoption before mutating protocol state.
        if key_slot == 1 {
            if self.state == ChatState::Closed {
                return Err(rejected("chat is closed"));
            }
            crate::protocol::key_fingerprint(&*key_bytes)?;
        }
        let mut accepted = Vec::new();
        if sequence > self.in_seq_no {
            // Keep the legacy checkpoint's canonical TL representation.
            pending.body =
                Zeroizing::new(crate::enums::DecryptedMessageLayer::from(wrapper).to_bytes());
            self.pending_frames.insert(sequence, pending);
            self.pending_frame_keys.insert(sequence, fingerprint);
        } else {
            accepted.push(
                accepted_message(wrapper)
                    .map_err(|_| rejected("invalid recovered message encoding"))?,
            );
            for (&index, frame) in self.pending_frames.range((sequence + 1)..) {
                if index != sequence + accepted.len() as i64 {
                    break;
                }
                let wrapper = framing::unwrap(&frame.body)
                    .map_err(|_| rejected("invalid recovered message encoding"))?;
                accepted.push(
                    accepted_message(wrapper)
                        .map_err(|_| rejected("invalid recovered message encoding"))?,
                );
            }
            self.in_seq_no += accepted.len() as i64;
            self.pending_frames
                .retain(|&index, _| index >= self.in_seq_no);
            self.pending_frame_keys
                .retain(|&index, _| index >= self.in_seq_no);
            if let Some(last) = accepted.last() {
                self.peer_in_seq_no = last.in_seq_no / 2;
                self.wrapper_layer = last.layer;
            }
        }
        if let Some((&first, _)) = self.pending_frames.first_key_value() {
            if self.gap_end.is_none_or(|end| self.in_seq_no >= end) {
                let parity = i64::from(!self.is_outbound());
                let span = (self.in_seq_no * 2 + parity, (first - 1) * 2 + parity);
                self.gap_end = Some(first);
                self.resend_due = Some(span);
                self.resend_request = Some(span);
            }
            self.gap_requested = true;
        } else {
            self.gap_requested = false;
            self.gap_end = None;
            self.resend_due = None;
            self.resend_request = None;
        }
        self.negotiated_layer = announced;
        self.rekey.incoming_key_cutover = cutover;
        if let Some(action) = immediate {
            self.immediate_actions.push(action);
        }
        if key_slot == 1 {
            self.adopt_rekey_key(KeySlot(*key_bytes), true)?;
            self.rekey.pending_noop = true;
        } else if key_slot == 0 && self.rekey.previous.is_some() {
            self.rekey.confirmed = true;
        }
        if key_slot != 2 {
            self.rekey.messages = self.rekey.messages.saturating_add(1);
        }
        for message in &accepted {
            if let Some(ttl) = message
                .action
                .as_ref()
                .filter(|act| act["id"] == 0xa173_3aec_u32)
                .and_then(|act| act["fields"]["ttl_seconds"].as_i64())
                .and_then(|value| i32::try_from(value).ok())
                .filter(|&value| value >= 0)
            {
                self.ttl = ttl;
            }
        }
        self.retire_previous_key_if_settled();
        Ok(accepted)
    }
}
