//! Regressions for monotonic `qts` handling across `updates.getDifference`.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::test_fixture::{difference, fixture, request};
use super::*;
use grammers_mtsender::{DurableIngressHook, IngressReceiptKind};
use grammers_session::updates::MessageBoxes;
use grammers_tl_types::{self as tl, Serializable};

fn state_of(ingress: &DurableIngress) -> grammers_session::types::UpdatesState {
    MessageBoxes::from_durable_checkpoint(&ingress.checkpoint().unwrap())
        .unwrap()
        .session_state()
}

fn channel_participant_update(qts: i32) -> tl::enums::Update {
    tl::types::UpdateChannelParticipant {
        via_chatlist: false,
        channel_id: 43,
        date: 124,
        actor_id: 7,
        user_id: 8,
        prev_participant: None,
        new_participant: None,
        invite: None,
        qts,
    }
    .into()
}

#[tokio::test]
async fn zero_qts_difference_with_encrypted_messages_preserves_frontier_and_captures_batch() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let req = request(40).to_bytes();
    let response = difference(0);
    let permit = ingress.guard_request(2, &req).unwrap();
    ingress
        .guard_result(permit, 2, &req, &response.to_bytes())
        .unwrap();
    let state = state_of(&ingress);
    assert_eq!(
        (state.pts, state.qts, state.date, state.seq),
        (10, 40, 124, 2)
    );
    assert!(!ingress.is_failed());
    let replayed = ingress.replay().unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].1.0.len(), 2);
}

#[tokio::test]
async fn zero_qts_difference_with_higher_secondary_update_advances_frontier() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let req = request(40).to_bytes();
    let response: tl::enums::updates::Difference = tl::types::updates::Difference {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![channel_participant_update(42)],
        chats: vec![],
        users: vec![],
        state: tl::types::updates::State {
            pts: 12,
            qts: 0,
            date: 124,
            seq: 2,
            unread_count: 0,
        }
        .into(),
    }
    .into();
    let permit = ingress.guard_request(2, &req).unwrap();
    ingress
        .guard_result(permit, 2, &req, &response.to_bytes())
        .unwrap();
    let state = state_of(&ingress);
    assert_eq!(
        (state.pts, state.qts, state.date, state.seq),
        (12, 42, 124, 2)
    );
    assert!(!ingress.is_failed());
}

#[tokio::test]
async fn lower_positive_qts_difference_and_slice_preserve_monotonic_frontier() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let req1 = request(40).to_bytes();
    let slice: tl::enums::updates::Difference = tl::types::updates::DifferenceSlice {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        intermediate_state: tl::types::updates::State {
            pts: 11,
            qts: 35,
            date: 124,
            seq: 2,
            unread_count: 0,
        }
        .into(),
    }
    .into();
    let permit1 = ingress.guard_request(2, &req1).unwrap();
    ingress
        .guard_result(permit1, 2, &req1, &slice.to_bytes())
        .unwrap();
    let mid = state_of(&ingress);
    assert_eq!((mid.pts, mid.qts, mid.date, mid.seq), (11, 40, 124, 2));
    assert!(!ingress.is_failed());

    let req2 = tl::functions::updates::GetDifference {
        pts: 11,
        pts_limit: None,
        pts_total_limit: None,
        date: 124,
        qts: 40,
        qts_limit: None,
    }
    .to_bytes();
    let final_diff: tl::enums::updates::Difference = tl::types::updates::Difference {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        state: tl::types::updates::State {
            pts: 15,
            qts: 39,
            date: 125,
            seq: 3,
            unread_count: 0,
        }
        .into(),
    }
    .into();
    let permit2 = ingress.guard_request(2, &req2).unwrap();
    ingress
        .guard_result(permit2, 2, &req2, &final_diff.to_bytes())
        .unwrap();
    let after = state_of(&ingress);
    assert_eq!(
        (after.pts, after.qts, after.date, after.seq),
        (15, 40, 125, 3)
    );
    assert!(!ingress.is_failed());
}

#[tokio::test]
async fn negative_qts_difference_and_slice_fail_closed() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let req = request(40).to_bytes();
    let negative_diff: tl::enums::updates::Difference = tl::types::updates::Difference {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        state: tl::types::updates::State {
            pts: 12,
            qts: -1,
            date: 124,
            seq: 2,
            unread_count: 0,
        }
        .into(),
    }
    .into();
    let permit = ingress.guard_request(2, &req).unwrap();
    assert!(
        ingress
            .guard_result(permit, 2, &req, &negative_diff.to_bytes())
            .is_err()
    );
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(ingress.is_failed());

    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let negative_slice: tl::enums::updates::Difference = tl::types::updates::DifferenceSlice {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        intermediate_state: tl::types::updates::State {
            pts: 12,
            qts: -1,
            date: 124,
            seq: 2,
            unread_count: 0,
        }
        .into(),
    }
    .into();
    let permit = ingress.guard_request(2, &req).unwrap();
    assert!(
        ingress
            .guard_result(permit, 2, &req, &negative_slice.to_bytes())
            .is_err()
    );
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(ingress.is_failed());
}

#[tokio::test]
async fn direct_commit_qts_rewind_still_fails_closed_in_ledger() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let mut rewound = MessageBoxes::new();
    rewound.set_state(tl::types::updates::State {
        pts: 10,
        qts: 39,
        date: 124,
        seq: 2,
        unread_count: 0,
    });
    let after = rewound.durable_checkpoint().unwrap();
    assert!(
        ingress
            .commit(
                &before,
                &after,
                IngressReceiptKind::Difference,
                &[],
                &Default::default(),
            )
            .is_err()
    );
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(ingress.is_failed());
}
