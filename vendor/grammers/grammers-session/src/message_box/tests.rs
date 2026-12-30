// Copyright 2020 - developers of the `grammers` project.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::cell::RefCell;
use std::ops::Add;
use std::time::Duration;

use grammers_tl_types as tl;

use super::defs::{
    Gap, MessageBox, MessageBoxes, NO_DATE, NO_PTS, NO_SEQ, NO_UPDATES_TIMEOUT, State,
    UpdateAndPeers,
};
use super::{PrematureEndReason, next_updates_deadline};
use crate::message_box::POSSIBLE_GAP_TIMEOUT;
use crate::message_box::defs::UpdatesLike;
use crate::types::{ChannelState, UpdatesState};

thread_local! {
    static NOW: RefCell<Instant> = const { RefCell::new(Instant(Duration::ZERO)) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant(Duration);

impl Instant {
    pub fn now() -> Self {
        NOW.with_borrow(|now| *now)
    }
    pub fn saturating_duration_since(self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }
    pub fn checked_sub(self, duration: Duration) -> Option<Self> {
        self.0.checked_sub(duration).map(Self)
    }
}

impl Add<Duration> for Instant {
    type Output = Self;

    fn add(self, rhs: Duration) -> Self::Output {
        Self(self.0 + rhs)
    }
}

fn reset_time() {
    NOW.with_borrow_mut(|now| now.0 = Duration::ZERO);
}

fn advance_time_by(duration: Duration) {
    NOW.with_borrow_mut(|now| now.0 += duration);
}

fn state(date: i32, seq: i32, pts: i32, qts: i32) -> tl::types::updates::State {
    tl::types::updates::State {
        pts,
        qts,
        date,
        seq,
        unread_count: 0,
    }
}

fn update(pts: i32) -> tl::enums::Update {
    tl::enums::Update::DeleteMessages(tl::types::UpdateDeleteMessages {
        messages: Vec::new(),
        pts,
        pts_count: 1,
    })
}

fn updates(date: i32, seq: i32, pts: i32) -> UpdatesLike {
    UpdatesLike::Updates(tl::enums::Updates::Updates(tl::types::Updates {
        updates: vec![update(pts)],
        users: Vec::new(),
        chats: Vec::new(),
        date,
        seq,
    }))
}

fn channel_update(channel_id: i64, pts: i32) -> tl::enums::Update {
    tl::enums::Update::DeleteChannelMessages(tl::types::UpdateDeleteChannelMessages {
        channel_id,
        messages: Vec::new(),
        pts,
        pts_count: 1,
    })
}

fn channel_updates(channel_id: i64, date: i32, seq: i32, pts: i32) -> UpdatesLike {
    UpdatesLike::Updates(tl::enums::Updates::Updates(tl::types::Updates {
        updates: vec![channel_update(channel_id, pts)],
        users: Vec::new(),
        chats: Vec::new(),
        date,
        seq,
    }))
}

fn updates_ok(date: i32, seq: i32, pts: i32) -> Result<UpdateAndPeers, Gap> {
    Ok((
        vec![(
            update(pts),
            State {
                date,
                seq,
                message_box: Some(MessageBox::Common { pts }),
            },
        )],
        Vec::new(),
        Vec::new(),
    ))
}

fn merge_updates(updates: Vec<Result<UpdateAndPeers, Gap>>) -> Result<UpdateAndPeers, Gap> {
    updates
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map(|updates| {
            updates
                .into_iter()
                .fold((Vec::new(), Vec::new(), Vec::new()), |mut result, tuple| {
                    result.0.extend(tuple.0);
                    result.1.extend(tuple.1);
                    result.2.extend(tuple.2);
                    result
                })
        })
}

fn get_difference(date: i32, pts: i32, qts: i32) -> tl::functions::updates::GetDifference {
    tl::functions::updates::GetDifference {
        pts,
        pts_limit: None,
        pts_total_limit: None,
        date,
        qts,
        qts_limit: None,
    }
}

fn get_channel_difference(id: i64, pts: i32) -> tl::functions::updates::GetChannelDifference {
    tl::functions::updates::GetChannelDifference {
        force: false,
        channel: tl::enums::InputChannel::Channel(tl::types::InputChannel {
            channel_id: id,
            access_hash: 0,
        }),
        filter: tl::enums::ChannelMessagesFilter::Empty,
        pts,
        limit: 0,
    }
}

#[test]
fn test_connect_flow_empty() {
    reset_time();
    let state = UpdatesState {
        pts: NO_PTS,
        qts: NO_PTS,
        date: NO_DATE,
        seq: NO_SEQ,
        channels: Vec::new(),
    };
    let message_boxes = MessageBoxes::load(state.clone());

    assert!(message_boxes.is_empty());
    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.get_channel_difference(), None);
    assert_eq!(message_boxes.session_state(), state)
}

#[test]
fn test_connect_flow_with_data() {
    reset_time();
    let state = UpdatesState {
        pts: 12,
        qts: 34,
        date: 56,
        seq: 78,
        channels: vec![ChannelState { id: 43, pts: 21 }],
    };
    let message_boxes = MessageBoxes::load(state.clone());

    assert!(!message_boxes.is_empty());
    assert_eq!(
        message_boxes.get_difference(),
        Some(get_difference(56, 12, 34))
    );
    assert_eq!(
        message_boxes.get_channel_difference(),
        Some(get_channel_difference(43, 21))
    );
    assert_eq!(message_boxes.session_state(), state)
}

#[test]
fn test_complete_login_flow() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();
    assert!(message_boxes.is_empty());

    message_boxes.set_state(state(56, 78, 12, 34));
    assert!(!message_boxes.is_empty());
    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.get_channel_difference(), None);
    assert_eq!(
        message_boxes.session_state(),
        UpdatesState {
            pts: 12,
            qts: 34,
            date: 56,
            seq: 78,
            channels: Vec::new()
        }
    )
}

#[test]
fn test_iter_dialogs_flow() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.try_set_channel_state(98, 76);
    message_boxes.try_set_channel_state(54, 32);
    message_boxes.try_set_channel_state(98, 10);

    assert_eq!(
        message_boxes.session_state(),
        UpdatesState {
            channels: vec![
                // Notably: sorted, and only the first set is kept.
                ChannelState { id: 54, pts: 32 },
                ChannelState { id: 98, pts: 76 },
            ],
            ..message_boxes.session_state()
        }
    )
}

#[test]
fn test_next_raw_update_flow_empty() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    let deadline = next_updates_deadline();
    assert_eq!(message_boxes.check_deadlines(), deadline);
    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.get_channel_difference(), None);

    advance_time_by(NO_UPDATES_TIMEOUT / 2); // assert unchanged since previous deadline was not met yet
    assert_eq!(message_boxes.check_deadlines(), deadline);
    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.get_channel_difference(), None);

    advance_time_by(NO_UPDATES_TIMEOUT); // assert changed to avoid sleeping with no delay
    assert_eq!(message_boxes.check_deadlines(), next_updates_deadline());
    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.get_channel_difference(), None);

    advance_time_by(NO_UPDATES_TIMEOUT + Duration::from_secs(1)); // assert change based on now, not last deadline
    assert_eq!(message_boxes.check_deadlines(), next_updates_deadline());
    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.get_channel_difference(), None);
}

#[test]
fn test_next_raw_update_flow_common_timeout() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();
    message_boxes.set_state(state(56, 78, 12, 34));

    advance_time_by(NO_UPDATES_TIMEOUT);

    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.check_deadlines(), Instant::now());
    assert_eq!(
        message_boxes.get_difference(),
        Some(get_difference(56, 12, 34))
    );

    message_boxes
        .apply_difference(tl::types::updates::DifferenceEmpty { date: 90, seq: 91 }.into());

    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.check_deadlines(), next_updates_deadline());
    assert_eq!(
        message_boxes.session_state(),
        UpdatesState {
            pts: 12,
            qts: 34,
            date: 90,
            seq: 91,
            channels: Vec::new()
        }
    );
}

#[test]
fn test_next_raw_update_flow_channel_timeout() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();
    message_boxes.try_set_channel_state(12, 34);

    advance_time_by(NO_UPDATES_TIMEOUT);

    assert_eq!(message_boxes.get_channel_difference(), None);
    assert_eq!(message_boxes.check_deadlines(), Instant::now());
    assert_eq!(
        message_boxes.get_channel_difference(),
        Some(get_channel_difference(12, 34))
    );

    message_boxes.apply_channel_difference(
        tl::types::updates::ChannelDifferenceEmpty {
            r#final: true,
            pts: 56,
            timeout: None,
        }
        .into(),
    );

    assert_eq!(message_boxes.get_difference(), None);
    assert_eq!(message_boxes.check_deadlines(), next_updates_deadline());
    assert_eq!(
        message_boxes.session_state(),
        UpdatesState {
            channels: vec![ChannelState { id: 12, pts: 56 }],
            ..message_boxes.session_state()
        }
    );
}

#[test]
fn test_next_raw_update_flow_channel_issues() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();
    message_boxes.try_set_channel_state(12, 34);

    advance_time_by(NO_UPDATES_TIMEOUT);
    assert_eq!(message_boxes.check_deadlines(), Instant::now());
    assert!(message_boxes.get_channel_difference().is_some());

    message_boxes.end_channel_difference(PrematureEndReason::TemporaryServerIssues);
    assert!(message_boxes.get_channel_difference().is_none());
    assert_eq!(
        message_boxes.session_state(),
        UpdatesState {
            channels: vec![ChannelState { id: 12, pts: 34 }],
            ..message_boxes.session_state()
        }
    );
}

#[test]
fn test_next_raw_update_flow_channel_ban() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();
    message_boxes.try_set_channel_state(12, 34);

    advance_time_by(NO_UPDATES_TIMEOUT);
    assert_eq!(message_boxes.check_deadlines(), Instant::now());
    assert!(message_boxes.get_channel_difference().is_some());

    message_boxes.end_channel_difference(PrematureEndReason::Banned);
    assert!(message_boxes.get_channel_difference().is_none());
    assert_eq!(
        message_boxes.session_state(),
        UpdatesState {
            channels: vec![],
            ..message_boxes.session_state()
        }
    );
}

#[test]
fn test_next_raw_update_flow_no_new_get_diff_if_already_fetching() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    // t(0) = first channel registers timeout at t(3)
    message_boxes.try_set_channel_state(11, 12);
    let expected_first_deadline = next_updates_deadline();

    // t(2) = second and third channel register timeout at t(5)
    advance_time_by(2 * (NO_UPDATES_TIMEOUT / 3));
    message_boxes.try_set_channel_state(21, 22);
    message_boxes.try_set_channel_state(31, 32);
    let expected_second_deadline = next_updates_deadline();

    // t(4) = first channel times out
    advance_time_by(2 * (NO_UPDATES_TIMEOUT / 3));
    assert_eq!(message_boxes.check_deadlines(), expected_first_deadline);
    assert_eq!(
        message_boxes.get_channel_difference(),
        Some(get_channel_difference(11, 12))
    );

    // t(6) = second and third channel should have timed out by now, but didn't yet
    advance_time_by(2 * (NO_UPDATES_TIMEOUT / 3));
    message_boxes.end_channel_difference(PrematureEndReason::TemporaryServerIssues);
    assert_eq!(message_boxes.get_channel_difference(), None);

    // t(6) = checking deadlines now triggers difference for second and third
    assert_eq!(message_boxes.check_deadlines(), expected_second_deadline);
    assert_eq!(
        message_boxes.get_channel_difference(),
        Some(get_channel_difference(21, 22))
    );
    message_boxes.end_channel_difference(PrematureEndReason::TemporaryServerIssues);
    assert_eq!(
        message_boxes.get_channel_difference(),
        Some(get_channel_difference(31, 32))
    );
    message_boxes.end_channel_difference(PrematureEndReason::TemporaryServerIssues);
    assert_eq!(message_boxes.get_channel_difference(), None);
}

#[test]
fn test_process_socket_updates_flow_already_processed() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));

    for (seq, pts) in [
        (33, 57),     // seq already applied (<)
        (34, 57),     // seq already applied (=)
        (35, 55),     // seq ok (>), pts already applied (<)
        (35, 56),     // seq ok (>), pts already applied (=)
        (NO_PTS, 55), // seq ok (0), pts already applied (<)
        (NO_PTS, 56), // seq ok (0), pts already applied (=)
    ] {
        assert_eq!(
            message_boxes.process_updates(updates(13, seq, pts)), // date doesn't matter
            Ok((Vec::new(), Vec::new(), Vec::new()))
        );
    }
}

#[test]
fn test_process_socket_updates_flow_common_already_applied() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));

    for (seq, pts) in [
        (33, 57),     // seq already applied (<)
        (34, 57),     // seq already applied (=)
        (35, 55),     // seq ok (>), pts already applied (<)
        (35, 56),     // seq ok (>), pts already applied (=)
        (NO_PTS, 55), // seq ok (0), pts already applied (<)
        (NO_PTS, 56), // seq ok (0), pts already applied (=)
    ] {
        assert_eq!(
            message_boxes.process_updates(updates(13, seq, pts)), // date doesn't matter
            Ok((Vec::new(), Vec::new(), Vec::new()))
        );
    }
}

#[test]
fn test_process_socket_updates_flow_common_difference_ok() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));
    message_boxes.try_begin_get_diff(super::Key::Common);

    assert_eq!(
        message_boxes.get_difference(),
        Some(get_difference(12, 56, 78))
    );
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 57)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    assert_eq!(
        message_boxes.get_difference(),
        Some(get_difference(12, 56, 78))
    );
    let delivered = message_boxes.apply_difference(
        tl::types::updates::Difference {
            new_messages: Vec::new(),
            new_encrypted_messages: Vec::new(),
            other_updates: vec![update(57)],
            chats: Vec::new(),
            topics: None,
            users: Vec::new(),
            state: state(12, 34, 57, 78).into(),
        }
        .into(),
    );
    assert_eq!(delivered, updates_ok(12, 34, 57).unwrap());
    assert!(message_boxes.get_difference().is_none());
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 57)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
}

#[test]
fn test_process_socket_updates_flow_common_ok() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));

    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 57)),
        updates_ok(12, 34, 57)
    );
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, 35, 58)),
        updates_ok(12, 35, 58)
    );
    assert_eq!(
        message_boxes.process_updates(updates(13, 36, 59)),
        updates_ok(13, 36, 59)
    );
    assert_eq!(
        message_boxes.process_updates(updates(14, NO_SEQ, 60)),
        updates_ok(14, 36, 60)
    );
}

#[test]
fn test_process_socket_updates_flow_common_seq_gap() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));

    assert_eq!(message_boxes.process_updates(updates(13, 36, 57)), Err(Gap));
    assert_eq!(
        message_boxes.get_difference(),
        Some(get_difference(12, 56, 78))
    );
}

#[test]
fn test_process_socket_updates_flow_common_pts_possible_gap_resolves() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));

    // No additional updates before gap resolves.
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 58)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(POSSIBLE_GAP_TIMEOUT / 2);
    message_boxes.check_deadlines();
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 57)),
        merge_updates(vec![updates_ok(12, 34, 57), updates_ok(12, 34, 58)])
    );

    // One additional update before gap resolves.
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 61)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(POSSIBLE_GAP_TIMEOUT / 4);
    message_boxes.check_deadlines();
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 60)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(POSSIBLE_GAP_TIMEOUT / 4);
    message_boxes.check_deadlines();
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 59)),
        merge_updates(vec![
            updates_ok(12, 34, 59),
            updates_ok(12, 34, 60),
            updates_ok(12, 34, 61),
        ])
    );
}

#[test]
fn test_process_socket_updates_flow_common_pts_gap() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();

    message_boxes.set_state(state(12, 34, 56, 78));

    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 58)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(3 * (POSSIBLE_GAP_TIMEOUT / 2));
    assert_eq!(message_boxes.get_difference(), None);
    message_boxes.check_deadlines();
    assert_eq!(
        message_boxes.get_difference(),
        Some(get_difference(12, 56, 78))
    );
}

#[test]
fn test_process_socket_updates_trickle_causes_gap() {
    reset_time();
    let gap_deadline: Instant = Instant::now() + POSSIBLE_GAP_TIMEOUT;
    let mut message_boxes = MessageBoxes::new();
    message_boxes.set_state(state(12, 34, 56, 78));

    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 58)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(2 * (POSSIBLE_GAP_TIMEOUT / 5));
    assert_eq!(message_boxes.check_deadlines(), gap_deadline);
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 59)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(2 * (POSSIBLE_GAP_TIMEOUT / 5));
    assert_eq!(message_boxes.check_deadlines(), gap_deadline);
    assert_eq!(
        message_boxes.process_updates(updates(NO_DATE, NO_SEQ, 60)),
        Ok((Vec::new(), Vec::new(), Vec::new()))
    );
    advance_time_by(2 * (POSSIBLE_GAP_TIMEOUT / 5));
    assert_eq!(message_boxes.check_deadlines(), gap_deadline);
    assert!(message_boxes.get_difference().is_some());
}

#[test]
fn test_process_socket_update_for_new_channel_dispatches_first_update() {
    reset_time();
    let mut message_boxes = MessageBoxes::new();
    let (channel_id, date, seq, pts) = (12, 0, 0, 78);
    let ret = message_boxes.process_updates(channel_updates(channel_id, date, seq, pts));
    assert_eq!(
        ret,
        Ok((
            vec![(
                channel_update(channel_id, pts),
                State {
                    date,
                    seq,
                    message_box: Some(MessageBox::Channel { channel_id, pts })
                }
            )],
            vec![],
            vec![]
        ))
    );
}

#[test]
fn test_common_and_channel_difference_do_not_duplicate_message() {
    reset_time();
    let state = UpdatesState {
        pts: 12,
        qts: 34,
        date: 56,
        seq: 78,
        channels: vec![ChannelState { id: 43, pts: 21 }],
    };
    let mut message_boxes = MessageBoxes::load(state.clone());
    let message = tl::enums::Message::Empty(tl::types::MessageEmpty {
        id: 42,
        peer_id: Some(tl::enums::Peer::Channel(tl::types::PeerChannel {
            channel_id: 43,
        })),
    });
    assert!(
        message_boxes
            .getting_diff_for
            .contains(&super::Key::Channel(43))
    );
    let (updates, _, _) = message_boxes.apply_difference(
        tl::enums::updates::Difference::Difference(tl::types::updates::Difference {
            new_messages: vec![],
            new_encrypted_messages: vec![],
            other_updates: vec![tl::enums::Update::NewChannelMessage(
                tl::types::UpdateNewChannelMessage {
                    message: message.clone(),
                    pts: 23,
                    pts_count: 1,
                },
            )],
            chats: vec![],
            users: vec![],
            topics: None,
            state: tl::enums::updates::State::State(tl::types::updates::State {
                pts: 14,
                qts: 0,
                date: NO_DATE,
                seq: NO_SEQ,
                unread_count: 0,
            }),
        }),
    );
    assert_eq!(updates, vec![]);

    let (updates, _, _) = message_boxes.apply_channel_difference(
        tl::enums::updates::ChannelDifference::Difference(tl::types::updates::ChannelDifference {
            r#final: true,
            pts: 23,
            timeout: None,
            new_messages: vec![message.clone()],
            other_updates: vec![],
            chats: vec![],
            users: vec![],
            topics: None,
        }),
    );

    assert_eq!(updates.len(), 1);
}

#[test]
fn channel_possible_gap_overflow_triggers_diff_instead_of_bloating_checkpoint() {
    let mut message_boxes = MessageBoxes::load(UpdatesState {
        pts: 10,
        qts: 40,
        date: 123,
        seq: 1,
        channels: vec![ChannelState { id: 77, pts: 1 }],
    });
    // Clear startup getting_diff_for entries so live out-of-order channel updates
    // enter the possible_gap buffer.
    let _ = message_boxes.apply_difference(tl::enums::updates::Difference::Empty(
        tl::types::updates::DifferenceEmpty { date: 123, seq: 1 },
    ));
    message_boxes.end_channel_difference_for(77, PrematureEndReason::TemporaryServerIssues);
    assert!(message_boxes.get_channel_difference().is_none());

    for pts in 10..75 {
        let message = tl::enums::Message::Empty(tl::types::MessageEmpty {
            id: pts,
            peer_id: Some(tl::enums::Peer::Channel(tl::types::PeerChannel {
                channel_id: 77,
            })),
        });
        let updates = UpdatesLike::Updates(tl::enums::Updates::Updates(tl::types::Updates {
            updates: vec![tl::enums::Update::NewChannelMessage(
                tl::types::UpdateNewChannelMessage {
                    message,
                    pts,
                    pts_count: 1,
                },
            )],
            users: vec![],
            chats: vec![],
            date: 124,
            seq: 2,
        }));
        let _ = message_boxes.process_updates(updates);
    }

    assert!(
        message_boxes.get_channel_difference().is_some(),
        "overflowing channel possible_gap must trigger getChannelDifference instead of growing unboundedly"
    );
    let checkpoint = message_boxes.durable_checkpoint().unwrap();
    assert!(
        checkpoint.len() < 4096,
        "checkpoint should not retain 65 buffered channel gap updates, got {} bytes",
        checkpoint.len()
    );
}

fn encrypted_msg_update(qts: i32, random_id: i64) -> UpdatesLike {
    UpdatesLike::Updates(tl::enums::Updates::Updates(tl::types::Updates {
        updates: vec![tl::enums::Update::NewEncryptedMessage(
            tl::types::UpdateNewEncryptedMessage {
                message: tl::enums::EncryptedMessage::Message(tl::types::EncryptedMessage {
                    random_id,
                    chat_id: 7,
                    date: 124,
                    bytes: vec![1, 2, 3, 4],
                    file: tl::enums::EncryptedFile::Empty,
                }),
                qts,
            },
        )],
        users: vec![],
        chats: vec![],
        date: 124,
        seq: 0,
    }))
}

#[test]
fn zero_secondary_qts_seeds_on_first_encrypted_message_without_gap() {
    // 1. set_state with qts == 0 must not trap the first encrypted update in a gap.
    let mut from_state = MessageBoxes::new();
    from_state.set_state(state(100, 1, 10, 0));
    let (updates, _, _) = from_state
        .process_updates(encrypted_msg_update(315_000_001, 11))
        .unwrap();
    assert_eq!(updates.len(), 1);
    assert!(!from_state.has_secondary_gap());
    assert_eq!(from_state.session_state().qts, 315_000_001);

    // 2. apply_difference returning state.qts == 0 must not insert a zero Key::Secondary trap.
    let mut from_diff = MessageBoxes::load(UpdatesState {
        pts: 10,
        qts: 0,
        date: 100,
        seq: 1,
        channels: vec![],
    });
    let _ = from_diff.apply_difference(tl::enums::updates::Difference::Difference(
        tl::types::updates::Difference {
            new_messages: vec![],
            new_encrypted_messages: vec![],
            other_updates: vec![],
            chats: vec![],
            users: vec![],
            topics: None,
            state: tl::enums::updates::State::State(state(101, 1, 11, 0)),
        },
    ));
    let (updates, _, _) = from_diff
        .process_updates(encrypted_msg_update(315_000_001, 12))
        .unwrap();
    assert_eq!(updates.len(), 1);
    assert!(!from_diff.has_secondary_gap());
    assert_eq!(from_diff.session_state().qts, 315_000_001);

    // 3. An already-persisted checkpoint containing Key::Secondary { pts: 0 } must also seed.
    use super::LiveEntry;
    use super::defs::Key;
    let mut legacy = MessageBoxes::new();
    legacy.entries.push(LiveEntry {
        key: Key::Common,
        pts: 10,
        deadline: next_updates_deadline(),
        possible_gap: None,
    });
    legacy.entries.push(LiveEntry {
        key: Key::Secondary,
        pts: 0,
        deadline: next_updates_deadline(),
        possible_gap: None,
    });
    legacy.date = 100;
    legacy.seq = 1;
    let raw = legacy.durable_checkpoint().unwrap();
    let mut restored = MessageBoxes::from_durable_checkpoint(&raw).unwrap();
    let (updates, _, _) = restored
        .process_updates(encrypted_msg_update(315_000_001, 13))
        .unwrap();
    assert_eq!(updates.len(), 1);
    assert!(!restored.has_secondary_gap());
    assert_eq!(restored.session_state().qts, 315_000_001);

    // 4. Positive secondary gaps MUST still enter possible_gap.
    let (gap_updates, _, _) = restored
        .process_updates(encrypted_msg_update(315_000_005, 14))
        .unwrap();
    assert!(gap_updates.is_empty());
    assert!(restored.has_secondary_gap());
    assert_eq!(restored.session_state().qts, 315_000_001);
}

#[test]
fn check_deadlines_promotes_secondary_gap_while_channel_diff_active() {
    use super::defs::Key;
    reset_time();
    let mut mb = MessageBoxes::load(UpdatesState {
        pts: 10,
        qts: 40,
        date: 123,
        seq: 1,
        channels: vec![ChannelState { id: 77, pts: 5 }],
    });
    let _ = mb.apply_difference(tl::enums::updates::Difference::Empty(
        tl::types::updates::DifferenceEmpty { date: 123, seq: 1 },
    ));
    assert!(mb.get_difference().is_none());
    assert!(mb.get_channel_difference().is_some());

    // Create a secondary gap and advance the fake clock past POSSIBLE_GAP_TIMEOUT.
    let _ = mb.process_updates(encrypted_msg_update(45, 21)).unwrap();
    assert!(mb.has_secondary_gap());
    NOW.with_borrow_mut(|now| {
        *now = *now + POSSIBLE_GAP_TIMEOUT + Duration::from_millis(10);
    });
    assert!(mb.entry(Key::Secondary).unwrap().possible_gap.is_some());

    let _ = mb.check_deadlines();
    assert!(
        mb.get_difference().is_some(),
        "expired Key::Secondary gap must trigger getDifference even while Key::Channel diff is active"
    );
    assert!(mb.get_channel_difference().is_some());
}

#[test]
fn difference_too_long_retains_secondary_diff_when_pts_advances() {
    let mut mb = MessageBoxes::load(UpdatesState {
        pts: 10,
        qts: 40,
        date: 123,
        seq: 1,
        channels: vec![],
    });
    assert!(mb.get_difference().is_some());

    // First TooLong advances pts from 10 -> 50: must keep Key::Secondary getting_diff_for.
    let _ = mb.apply_difference(tl::enums::updates::Difference::TooLong(
        tl::types::updates::DifferenceTooLong { pts: 50 },
    ));
    let follow_up = mb
        .get_difference()
        .expect("Key::Secondary must remain pending after TooLong advances pts");
    assert_eq!((follow_up.pts, follow_up.qts), (50, 40));

    // Second TooLong with no pts progress must clear Key::Secondary (no infinite loop).
    let _ = mb.apply_difference(tl::enums::updates::Difference::TooLong(
        tl::types::updates::DifferenceTooLong { pts: 50 },
    ));
    assert!(mb.get_difference().is_none());
}

#[test]
fn zero_qts_encrypted_message_dispatches_without_rewinding_secondary_frontier() {
    reset_time();
    let mut mb = MessageBoxes::new();
    mb.set_state(state(100, 1, 10, 427_181_692));

    let (updates, _, _) = mb.process_updates(encrypted_msg_update(0, 77)).unwrap();
    assert_eq!(updates.len(), 1);
    assert!(matches!(
        &updates[0].0,
        tl::enums::Update::NewEncryptedMessage(u) if u.qts == 0
    ));
    assert_eq!(mb.session_state().qts, 427_181_692);
    assert!(!mb.has_secondary_gap());
}

#[test]
fn stale_seq_container_retains_encrypted_message_without_rewinding_seq() {
    reset_time();
    let mut mb = MessageBoxes::new();
    mb.set_state(state(12, 34, 56, 40));

    let mixed = UpdatesLike::Updates(
        tl::types::Updates {
            updates: vec![
                update(57),
                tl::types::UpdateNewEncryptedMessage {
                    message: tl::types::EncryptedMessageService {
                        random_id: 99,
                        chat_id: 7,
                        date: 100,
                        bytes: vec![1, 2, 3],
                    }
                    .into(),
                    qts: 41,
                }
                .into(),
            ],
            users: vec![],
            chats: vec![],
            date: 13,
            seq: 34,
        }
        .into(),
    );
    let (emitted, _, _) = mb.process_updates(mixed).unwrap();
    assert_eq!(
        emitted.len(),
        1,
        "encrypted message inside stale seq packet must still be delivered"
    );
    assert!(matches!(
        &emitted[0].0,
        tl::enums::Update::NewEncryptedMessage(u) if u.qts == 41
    ));
    let st = mb.session_state();
    assert_eq!(st.seq, 34);
    assert_eq!(st.date, 12);
    assert_eq!(st.pts, 56);
    assert_eq!(st.qts, 41);

    // Cloud-only Updates with stale seq must remain skipped.
    let (cloud_only, _, _) = mb.process_updates(updates(13, 34, 57)).unwrap();
    assert!(cloud_only.is_empty());
    assert_eq!(mb.session_state().seq, 34);
    assert_eq!(mb.session_state().pts, 56);
}

#[test]
fn lower_positive_qts_encrypted_message_dispatches_preserving_monotonic_qts() {
    reset_time();
    let mut mb = MessageBoxes::new();
    mb.set_state(state(12, 34, 56, 427_181_692));

    for (qts, rid) in [(100, 88), (427_181_692, 89)] {
        let (emitted, _, _) = mb.process_updates(encrypted_msg_update(qts, rid)).unwrap();
        assert_eq!(
            emitted.len(),
            1,
            "lower/equal positive qts encrypted message must still be delivered"
        );
        assert!(matches!(
            emitted[0].1.message_box,
            Some(super::MessageBox::Secondary { qts: 427_181_692 })
        ));
        assert_eq!(mb.session_state().qts, 427_181_692);
        assert!(!mb.has_secondary_gap());
    }

    // Negative qts must fail closed and never emit or overwrite the frontier.
    let (neg, _, _) = mb.process_updates(encrypted_msg_update(-1, 90)).unwrap();
    assert!(neg.is_empty());
    assert_eq!(mb.session_state().qts, 427_181_692);
}
