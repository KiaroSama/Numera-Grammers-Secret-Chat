use serde_json::Value;

use crate::errors::SecretChatError;

pub fn build_service_action(
    kind: &str,
    first: i64,
    last: i64,
    ids: Vec<i64>,
) -> Result<Option<Value>, SecretChatError> {
    crate::ported::actions::build(kind.to_owned(), first, last, ids).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn check_lock_guard(
    generation: i64,
    current_generation: i64,
    stopping: bool,
    installed: bool,
) -> Result<Value, SecretChatError> {
    crate::ported::locking::check(generation, current_generation, stopping, installed).map_err(
        |err| SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        },
    )
}

pub fn remember_early_update(
    initial: i64,
    present: bool,
    discarded: bool,
    incoming_discarded: bool,
) -> Result<Value, SecretChatError> {
    crate::ported::establishment::remember(initial, present, discarded, incoming_discarded).map_err(
        |err| SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        },
    )
}

pub fn retained_outbox_content_ids(
    ids: Vec<i64>,
    services: Vec<bool>,
) -> Result<Vec<i64>, SecretChatError> {
    crate::ported::outbox::retained(ids, services).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn receive_history_projection(
    ids: Vec<i64>,
    remove: Vec<i64>,
    limit: i64,
    forget: bool,
) -> Result<Value, SecretChatError> {
    crate::ported::receive::history(ids, remove, limit, forget).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn ogg_looks_like_voice(header: &[u8]) -> Result<Value, SecretChatError> {
    crate::ported::ogg_tags::looks_like_voice(header.to_vec()).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn temporary_owned_roundtrip(prefix: &str) -> Result<Vec<bool>, SecretChatError> {
    crate::ported::temporary::owned_roundtrip(prefix.to_owned()).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_wrappers_cover_valid_and_rejected_paths() {
        let action = build_service_action("ttl", 60, 0, vec![]).expect("ttl action");
        assert!(action.is_some());
        assert!(
            build_service_action("unknown", 0, 0, vec![])
                .expect("unknown kind")
                .is_none()
        );
        assert!(matches!(
            build_service_action("ttl", i64::MAX, 0, vec![]),
            Err(SecretChatError::ParameterRejected { chat_id: None, .. })
        ));

        let lock = check_lock_guard(1, 1, false, true).expect("lock check");
        assert!(lock["generation"].is_null());
        assert!(lock["current"].is_null());
        let stopped = check_lock_guard(1, 2, true, false).expect("stopped lock");
        assert!(stopped["generation"].is_string());
        assert!(stopped["current"].is_string());

        let early = remember_early_update(1, false, false, false).expect("early update");
        assert_eq!(early["updated"], true);

        let retained = retained_outbox_content_ids(vec![10, 11, 10], vec![false, true, false])
            .expect("retained");
        assert_eq!(retained, vec![10]);

        let hist = receive_history_projection(vec![1, 2, 3], vec![2], 5, false).expect("history");
        assert_eq!(hist["retained"], serde_json::json!([1, 3]));

        let voice = ogg_looks_like_voice(b"not-ogg").expect("ogg check");
        assert!(voice.is_null());

        let temp = temporary_owned_roundtrip("lifecycle-unit").expect("temp roundtrip");
        assert!(!temp.is_empty());
        assert!(matches!(
            temporary_owned_roundtrip("bad/prefix"),
            Err(SecretChatError::ParameterRejected { chat_id: None, .. })
        ));
    }
}
