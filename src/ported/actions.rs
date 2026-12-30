//! Legacy compatibility adapter preserved for parity tests.
//! the source throws or raises: the caller gets an error there too. After changing a

/// Port of `build` (`rust/adapters/actions_adapter.py:10`).
pub fn build(
    kind: String,
    first: i64,
    last: i64,
    ids: Vec<i64>,
) -> Result<Option<serde_json::Value>, String> {
    use crate::{Serializable, actions::group_of, enums::DecryptedMessageAction, types};

    fn number(value: i64) -> Result<i32, String> {
        i32::try_from(value).or_else(|_| {
            u32::try_from(value)
                .map(|bits| bits as i32)
                .map_err(|_| "error: 'I' format requires 0 <= number <= 4294967295".into())
        })
    }

    let action: DecryptedMessageAction = match kind.as_str() {
        "ttl" => types::DecryptedMessageActionSetMessageTtl {
            ttl_seconds: number(first)?,
        }
        .into(),
        "read" => types::DecryptedMessageActionReadMessages { random_ids: ids }.into(),
        "delete" => types::DecryptedMessageActionDeleteMessages { random_ids: ids }.into(),
        "screenshot" => types::DecryptedMessageActionScreenshotMessages { random_ids: ids }.into(),
        "flush" => DecryptedMessageAction::FlushHistory,
        "typing" => types::DecryptedMessageActionTyping {
            action: types::SendMessageTypingAction {}.into(),
        }
        .into(),
        "layer" => types::DecryptedMessageActionNotifyLayer {
            layer: number(first)?,
        }
        .into(),
        "resend" => types::DecryptedMessageActionResend {
            start_seq_no: number(first)?,
            end_seq_no: number(last)?,
        }
        .into(),
        _ => return Ok(None),
    };
    Ok(Some(serde_json::json!({
        "bytes": {"$bytes": action.to_bytes()},
        "group": group_of(&action).as_str(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_baseline_contract() -> Result<(), String> {
        let v = build("resend".into(), 1, 5, vec![])?.ok_or("missing action")?;
        assert_eq!(v["group"], "protocol");
        assert_eq!(v["bytes"]["$bytes"].as_array().map(Vec::len), Some(12));
        Ok(())
    }
}
