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

#[tokio::test]
async fn dropped_channel_cursor_machine_commit_preserves_qts_and_permits_encrypted_ingress() {
    use super::test_fixture::{live, unprepared};
    use grammers_session::updates::PrematureEndReason;

    let (_dir, ingress, pool, _baseline) = unprepared(32);
    let mut machine = MessageBoxes::load(grammers_session::types::UpdatesState {
        pts: 10,
        qts: 40,
        date: 123,
        seq: 1,
        channels: vec![grammers_session::types::ChannelState { id: 43, pts: 0 }],
    });
    // Mirror startup catch-up after account-wide DifferenceEmpty completes so
    // only Channel(43) remains in recovery and live qts=41 applies immediately.
    let _ =
        machine.apply_difference(tl::types::updates::DifferenceEmpty { date: 123, seq: 1 }.into());
    let baseline = machine.durable_checkpoint().unwrap();
    ingress.prepare(&pool.handle, Some(baseline)).await.unwrap();
    ingress.core.lock().unwrap().verified = true;

    let channel_req = tl::functions::updates::GetChannelDifference {
        force: false,
        channel: tl::types::InputChannel {
            channel_id: 43,
            access_hash: 99,
        }
        .into(),
        filter: tl::enums::ChannelMessagesFilter::Empty,
        pts: 0,
        limit: 100,
    }
    .to_bytes();
    let permit = ingress.guard_request(2, &channel_req).unwrap();
    ingress.cancel_request(permit);

    let before = ingress.checkpoint().unwrap();
    machine = MessageBoxes::from_durable_checkpoint(&before).unwrap();
    machine.end_channel_difference_for(43, PrematureEndReason::Banned);
    let after = machine.durable_checkpoint().unwrap();
    ingress
        .commit(
            &before,
            &after,
            IngressReceiptKind::Machine,
            &[],
            &Default::default(),
        )
        .unwrap();

    assert!(!ingress.is_failed());
    assert!(ingress.core.lock().unwrap().issued.is_empty());
    let state = state_of(&ingress);
    assert!(state.channels.is_empty());
    assert_eq!((state.pts, state.qts), (10, 40));

    let live_update = live(41, 2, b"after-channel-drop".to_vec());
    let envelope = grammers_session::updates::durable::encode_live(&live_update).unwrap();
    let mut next_box = MessageBoxes::from_durable_checkpoint(&after).unwrap();
    let output = next_box.process_updates(live_update).unwrap();
    let after_live = next_box.durable_checkpoint().unwrap();
    let receipt = ingress
        .commit(
            &after,
            &after_live,
            IngressReceiptKind::Live,
            &envelope,
            &output,
        )
        .unwrap();
    assert!(receipt.is_some());
    assert!(!ingress.is_failed());
    assert_eq!(state_of(&ingress).qts, 41);
    let replayed = ingress.replay().unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].1.0.len(), 1);
}

#[tokio::test]
async fn canceled_account_difference_request_leaves_durable_ingress_healthy() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let req = request(40).to_bytes();
    let permit = ingress.guard_request(2, &req).unwrap();
    ingress.cancel_request(permit);
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(!ingress.is_failed());
    assert!(ingress.core.lock().unwrap().issued.is_empty());
}

#[tokio::test]
async fn startup_machine_begin_difference_persists_without_rewinding_frontier() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let empty_req = request(40).to_bytes();
    let empty_resp = tl::enums::updates::Difference::Empty(tl::types::updates::DifferenceEmpty {
        date: 123,
        seq: 1,
    })
    .to_bytes();
    let permit = ingress.guard_request(2, &empty_req).unwrap();
    ingress
        .guard_result(permit, 2, &empty_req, &empty_resp)
        .unwrap();

    let before = ingress.checkpoint().unwrap();
    let mut machine = MessageBoxes::from_durable_checkpoint(&before).unwrap();
    assert!(machine.get_difference().is_none());
    machine.begin_durable_difference(None).unwrap();
    let after = machine.durable_checkpoint().unwrap();
    let receipt = ingress
        .commit(
            &before,
            &after,
            IngressReceiptKind::Machine,
            &[],
            &Default::default(),
        )
        .unwrap();
    assert!(receipt.is_none());
    assert!(!ingress.is_failed());
    assert_eq!((state_of(&ingress).pts, state_of(&ingress).qts), (10, 40));
    let restored = MessageBoxes::from_durable_checkpoint(&ingress.checkpoint().unwrap()).unwrap();
    assert!(restored.get_difference().is_some());

    let diff_req = request(40).to_bytes();
    let diff_resp = tl::enums::updates::Difference::Difference(tl::types::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![
            tl::types::EncryptedMessageService {
                random_id: 41,
                chat_id: 7,
                date: 124,
                bytes: vec![41],
            }
            .into(),
        ],
        other_updates: vec![],
        chats: vec![],
        topics: None,
        users: vec![],
        state: tl::types::updates::State {
            pts: 10,
            qts: 41,
            date: 124,
            seq: 1,
            unread_count: 0,
        }
        .into(),
    })
    .to_bytes();
    let permit = ingress.guard_request(2, &diff_req).unwrap();
    ingress
        .guard_result(permit, 2, &diff_req, &diff_resp)
        .unwrap();
    assert!(!ingress.is_failed());
    assert_eq!(state_of(&ingress).qts, 41);
    let replayed = ingress.replay().unwrap();
    let updates: Vec<_> = replayed
        .iter()
        .flat_map(|(_, output)| output.0.iter())
        .collect();
    assert_eq!(updates.len(), 1);
}
