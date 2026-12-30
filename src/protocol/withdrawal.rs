use super::*;
use crate::crypto::encrypt_frame;
use std::collections::BTreeSet;
/// Withdraw content without losing sequence/RPC identity or protocol service work.
pub(crate) fn rewrite_retained_as_deletes(chat: &mut Chat, ids: &BTreeSet<i64>) -> Result<()> {
    let direction = chat.out_direction();
    let mut staged = Vec::new();
    for (&seq, row) in &chat.outbox {
        if row.service || !ids.contains(&row.random_id) {
            continue;
        }
        if row.body.is_empty() {
            return Err(Error::ResendUnavailable);
        }
        let fp_bytes: [u8; 8] = row
            .frame
            .get(..8)
            .ok_or(Error::ResendUnavailable)?
            .try_into()
            .map_err(|_| Error::ResendUnavailable)?;
        let fp = i64::from_le_bytes(fp_bytes);
        let key = crate::rekey::select_key(chat, fp)
            .ok_or(Error::ResendUnavailable)?
            .clone();
        let mut wrapper = framing::unwrap(&row.body)?;
        wrapper.message = types::DecryptedMessageService {
            random_id: row.random_id,
            action: types::DecryptedMessageActionDeleteMessages {
                random_ids: vec![row.random_id],
            }
            .into(),
        }
        .into();
        let new_body = enums::DecryptedMessageLayer::from(wrapper).to_bytes();
        let new_frame = encrypt_frame(&key, &new_body, direction)?;
        staged.push((seq, new_body, new_frame));
    }
    for (seq, new_body, new_frame) in staged {
        if let Some(row) = chat.outbox.get_mut(&seq) {
            row.body = new_body;
            row.frame = new_frame;
            row.file = None;
            row.service = true;
        }
    }
    Ok(())
}
