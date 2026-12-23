use super::{fake, fixture::*, soon, tl};
use crate::{
    Serializable,
    chat::{Chat, ChatState, DhRecord},
    crypto::{Direction, encrypt_frame},
    dh::{DhConfig, SecretExponent},
    types::DecryptedMessage,
};

#[tokio::test]
async fn startup_replay_retires_terminal_rows_and_recovers_healthy_chat() {
    let f = started().await;
    let mut closed = chat(7);
    closed.close();
    closed.paused = true;
    f.manager.test_install_chat(closed).unwrap();
    install(&f, 9);
    let absent = tl::types::UpdateNewEncryptedMessage {
        message: tl::types::EncryptedMessageService {
            random_id: 82,
            chat_id: 8,
            date: 124,
            bytes: vec![],
        }
        .into(),
        qts: 42,
    };
    capture(
        &f,
        vec![
            update(7, 41, 81, vec![]),
            absent.into(),
            update(9, 43, 83, frame(0, 83, "healthy after terminal rows")),
        ],
        2,
    )
    .await;
    let batches = f.ingress.pending_batches().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].updates().unwrap().0.len(), 3);
    assert!(batches[0].applied.is_empty());
    let binding = f.ingress.binding().unwrap();
    let path = f.dir.path().join("state/custody.bin");
    soon(f.manager.stop()).await.unwrap();

    let (recovered, ingress, _pool) = soon(reopen(&path, binding.clone())).await;
    assert!(ingress.pending_batches().unwrap().is_empty());
    assert!(recovered.pending_deliveries(7).unwrap().is_empty());
    let held = recovered.pending_deliveries(9).unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(message(&held[0]).message.random_id(), 83);
    assert_eq!(ingress.core.lock().unwrap().state.chats[&9].in_seq_no, 1);
    recovered.acknowledge_delivery(9, held[0].seq_no).unwrap();
    soon(recovered.stop()).await.unwrap();

    let (recovered, ingress, _pool) = soon(reopen(&path, binding)).await;
    assert!(ingress.pending_batches().unwrap().is_empty());
    assert!(recovered.pending_deliveries(9).unwrap().is_empty());
    {
        let core = ingress.core.lock().unwrap();
        assert_eq!(core.state.chats[&7].state, ChatState::Closed);
        assert_eq!(core.state.chats[&7].in_seq_no, 0);
        assert!(!core.state.chats.contains_key(&8));
        assert_eq!(core.state.chats[&9].in_seq_no, 1);
    }
    soon(recovered.stop()).await.unwrap();
}

#[tokio::test]
async fn startup_replay_defers_nonready_rows_until_chat_is_ready() {
    let f = started().await;
    let prime = fake::prime();
    let dh = DhConfig::new(2, &prime).unwrap();
    let local = SecretExponent::from_bytes([0x81; 256]);
    let remote = SecretExponent::from_bytes([0x82; 256]);
    let peer_public = dh.public_value(&remote);
    let key = dh.shared_key(&peer_public, &local).unwrap();
    let mut waiting = Chat::new(7, 88, 2000, false, ChatState::Waiting);
    waiting.handshake_secret = Some(local);
    waiting.peer_public = Some(peer_public.clone());
    waiting.dh = Some(DhRecord { g: 2, prime });
    f.manager.test_install_chat(waiting).unwrap();
    install(&f, 8);

    let body = DecryptedMessage {
        no_webpage: false,
        silent: false,
        random_id: 91,
        ttl: 0,
        message: "held during establishment".into(),
        media: None,
        entities: None,
        via_bot_name: None,
        reply_to_random_id: None,
        grouped_id: None,
    };
    let wrapper = crate::framing::wrap(body.into(), 144, 0, 1).unwrap();
    let wire = encrypt_frame(&key, &wrapper.to_bytes(), Direction::Initiator).unwrap();
    capture(
        &f,
        vec![
            update(7, 41, 91, wire),
            update(8, 42, 92, frame(0, 92, "healthy during establishment")),
        ],
        2,
    )
    .await;
    let binding = f.ingress.binding().unwrap();
    let path = f.dir.path().join("state/custody.bin");
    soon(f.manager.stop()).await.unwrap();

    let (recovered, ingress, pool) = soon(reopen(&path, binding)).await;
    let batches = ingress.pending_batches().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].cursor, 0);
    assert_eq!(batches[0].applied, [1].into());
    assert_eq!(recovered.status(7).unwrap().state, ChatState::Waiting);
    assert!(recovered.pending_deliveries(7).unwrap().is_empty());
    let held = recovered.pending_deliveries(8).unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(message(&held[0]).message.random_id(), 92);

    let established = tl::types::UpdateEncryption {
        chat: tl::types::EncryptedChat {
            id: 7,
            access_hash: 88,
            date: 124,
            admin_id: 2000,
            participant_id: 1000,
            g_a_or_b: peer_public,
            key_fingerprint: key.fingerprint(),
        }
        .into(),
        date: 124,
    }
    .into();
    let (tx, mut receiver) = super::super::test_fixture::receiver(&ingress, &pool).await;
    let (restored, _, _) = soon(receiver.next()).await.unwrap();
    assert_eq!(restored.len(), 1);
    assert!(matches!(
        restored[0].0,
        tl::enums::Update::NewEncryptedMessage(_)
    ));
    super::super::test_fixture::capture(&mut receiver, &tx, envelope(vec![established], 3)).await;
    soon(recovered.drain_ingress()).await.unwrap();
    assert_eq!(recovered.status(7).unwrap().state, ChatState::Ready);
    soon(recovered.drain_ingress()).await.unwrap();
    let held = recovered.pending_deliveries(7).unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(message(&held[0]).message.random_id(), 91);
    assert!(ingress.pending_batches().unwrap().is_empty());
    {
        let core = ingress.core.lock().unwrap();
        assert_eq!(core.state.chats[&7].in_seq_no, 1);
        assert_eq!(core.state.chats[&8].in_seq_no, 1);
    }
    soon(recovered.stop()).await.unwrap();
}

fn nonsecret_update(user_id: i64) -> tl::enums::Update {
    tl::types::UpdateUserStatus {
        user_id,
        status: tl::enums::UserStatus::Empty,
    }
    .into()
}

#[tokio::test]
async fn bulk_nonsecret_sweep_prunes_large_cloud_backlog_in_single_commit() {
    let f = started().await;
    install(&f, 7);
    let (tx, mut receiver) = super::super::test_fixture::receiver(&f.ingress, &f.pool).await;
    super::super::test_fixture::capture(
        &mut receiver,
        &tx,
        envelope((1..=25).map(nonsecret_update).collect(), 2),
    )
    .await;
    super::super::test_fixture::capture(&mut receiver, &tx, envelope(vec![], 0)).await;
    let mut mixed: Vec<tl::enums::Update> = (100..110).map(nonsecret_update).collect();
    mixed.push(update(
        7,
        41,
        81,
        frame(0, 81, "delivered after bulk sweep"),
    ));
    super::super::test_fixture::capture(&mut receiver, &tx, envelope(mixed, 3)).await;
    drop(receiver);
    assert_eq!(f.ingress.pending_batches().unwrap().len(), 2);

    soon(f.manager.drain_ingress()).await.unwrap();
    assert!(!f.ingress.is_failed());
    assert!(f.ingress.pending_batches().unwrap().is_empty());
    let held = f.manager.pending_deliveries(7).unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(message(&held[0]).message.random_id(), 81);
    soon(f.manager.stop()).await.unwrap();
}

#[tokio::test]
async fn bulk_nonsecret_sweep_preserves_paused_chat_row_and_is_idle_noop() {
    let f = started().await;
    let mut paused = chat(7);
    paused.paused = true;
    f.manager.test_install_chat(paused).unwrap();
    let (tx, mut receiver) = super::super::test_fixture::receiver(&f.ingress, &f.pool).await;
    super::super::test_fixture::capture(
        &mut receiver,
        &tx,
        envelope((1..=10).map(nonsecret_update).collect(), 2),
    )
    .await;
    let mut mixed: Vec<tl::enums::Update> = (20..25).map(nonsecret_update).collect();
    mixed.push(update(7, 41, 81, frame(0, 81, "held while paused")));
    super::super::test_fixture::capture(&mut receiver, &tx, envelope(mixed, 3)).await;
    drop(receiver);

    assert!(f.ingress.sweep_nonsecret_and_prune().unwrap());
    let remaining = f.ingress.pending_batches().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].applied.len(), 5);
    assert!(!f.ingress.row_applied(remaining[0].id, 5).unwrap());
    assert!(!f.ingress.sweep_nonsecret_and_prune().unwrap());
    soon(f.manager.stop()).await.unwrap();
}

#[tokio::test]
async fn machine_noop_commit_skips_redundant_disk_write() {
    use grammers_mtsender::{DurableIngressHook, IngressReceiptKind};
    let f = started().await;
    let before = f.ingress.checkpoint().unwrap();
    f.ingress
        .core
        .lock()
        .unwrap()
        .backend
        .fail_next_commit(crate::storage::CommitFault::BeforeReplace);
    let result = f
        .ingress
        .commit(
            &before,
            &before,
            IngressReceiptKind::Machine,
            &[],
            &(vec![], vec![], vec![]),
        )
        .unwrap();
    assert!(result.is_none());
    assert!(!f.ingress.is_failed());
    // Confirm the fault was never consumed by the no-op Machine commit.
    let manual = {
        use crate::storage::Storage;
        let mut core = f.ingress.core.lock().unwrap();
        let state = core.state.clone();
        core.backend.commit(&state)
    };
    assert!(
        manual.is_err(),
        "injected BeforeReplace fault must remain armed after a no-op Machine commit"
    );
}

#[tokio::test]
async fn channel_difference_without_secret_updates_skips_ledger_batch_and_replays_once() {
    use grammers_mtsender::DurableIngressHook;
    use grammers_session::updates::MessageBoxes;
    let f = started().await;
    let mut machine = MessageBoxes::load(grammers_session::types::UpdatesState {
        pts: 10,
        qts: 40,
        date: 123,
        seq: 1,
        channels: vec![grammers_session::types::ChannelState { id: 77, pts: 5 }],
    });
    let _ =
        machine.apply_difference(tl::types::updates::DifferenceEmpty { date: 123, seq: 1 }.into());
    machine.end_channel_difference_for(
        77,
        grammers_session::updates::PrematureEndReason::TemporaryServerIssues,
    );
    let seeded = machine.durable_checkpoint().unwrap();
    {
        let mut core = f.ingress.core.lock().unwrap();
        let mut ledger = core.ledger.clone();
        ledger.checkpoint = Some(crate::storage::SecretRecord::new(seeded));
        let state = core.state.clone();
        core.persist(state, ledger).unwrap();
    }
    let request = tl::functions::updates::GetChannelDifference {
        force: false,
        channel: tl::types::InputChannel {
            channel_id: 77,
            access_hash: 99,
        }
        .into(),
        filter: tl::enums::ChannelMessagesFilter::Empty,
        pts: 5,
        limit: 100,
    }
    .to_bytes();
    let response: tl::enums::updates::ChannelDifference = tl::types::updates::ChannelDifference {
        r#final: true,
        pts: 6,
        timeout: None,
        new_messages: vec![tl::enums::Message::Empty(tl::types::MessageEmpty {
            id: 1,
            peer_id: Some(tl::types::PeerChannel { channel_id: 77 }.into()),
        })],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        topics: None,
    }
    .into();
    let permit = f.ingress.guard_request(2, &request).unwrap();
    f.ingress
        .guard_result(permit, 2, &request, &response.to_bytes())
        .unwrap();
    assert!(!f.ingress.is_failed());
    assert!(
        f.ingress.pending_batches().unwrap().is_empty(),
        "non-secret channel difference must not retain an IngressBatch"
    );
    let restored = MessageBoxes::from_durable_checkpoint(&f.ingress.checkpoint().unwrap()).unwrap();
    assert_eq!(restored.session_state().channels[0].pts, 6);
    let first = f.ingress.replay().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1.0.len(), 1);
    assert!(
        f.ingress.replay().unwrap().is_empty(),
        "volatile channel replay must drain after single delivery"
    );
    soon(f.manager.stop()).await.unwrap();
}

#[tokio::test]
async fn empty_live_nonsecret_update_consumes_input_without_retaining_batch() {
    use grammers_mtsender::DurableIngressHook;
    let f = started().await;
    let empty_live = envelope(vec![], 0);
    f.ingress.stage_live(2, &empty_live).unwrap();
    assert_eq!(f.ingress.pending_live().unwrap().len(), 1);
    let (tx, mut receiver) = super::super::test_fixture::receiver(&f.ingress, &f.pool).await;
    drop(tx);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), receiver.next()).await;
    drop(receiver);
    assert!(!f.ingress.is_failed());
    assert!(f.ingress.pending_live().unwrap().is_empty());
    assert!(
        f.ingress.pending_batches().unwrap().is_empty(),
        "empty non-secondary live update must not retain an IngressBatch"
    );
    soon(f.manager.stop()).await.unwrap();
}

#[tokio::test]
async fn backward_clock_skew_within_tolerance_validates_while_far_future_fails() {
    let f = started().await;
    let (tx, mut receiver) = super::super::test_fixture::receiver(&f.ingress, &f.pool).await;
    super::super::test_fixture::capture(&mut receiver, &tx, envelope(vec![nonsecret_update(1)], 2))
        .await;
    drop(receiver);
    let limits = f.ingress.limits().unwrap();
    let base = serde_json::to_value(&f.ingress.core.lock().unwrap().ledger).unwrap();

    let mut slight_future = base.clone();
    slight_future["batches"][0]["created_ms"] =
        (super::super::ledger::now().unwrap() + 5_000).into();
    let ledger: super::super::ledger::Ledger = serde_json::from_value(slight_future).unwrap();
    assert!(
        ledger.encode_validated(&limits).is_ok(),
        "5s backward clock skew must be tolerated"
    );

    let mut far_future = base;
    far_future["batches"][0]["created_ms"] =
        (super::super::ledger::now().unwrap() + 120_000).into();
    let ledger: super::super::ledger::Ledger = serde_json::from_value(far_future).unwrap();
    assert!(
        matches!(
            ledger.encode_validated(&limits),
            Err(crate::error::Error::InvalidState)
        ),
        "120s future timestamp must still fail closed"
    );
    soon(f.manager.stop()).await.unwrap();
}

fn channel_live_update(channel_id: i64, pts: i32) -> grammers_session::updates::UpdatesLike {
    grammers_session::updates::UpdatesLike::Updates(
        tl::types::Updates {
            updates: vec![
                tl::types::UpdateNewChannelMessage {
                    message: tl::enums::Message::Empty(tl::types::MessageEmpty {
                        id: pts,
                        peer_id: Some(tl::types::PeerChannel { channel_id }.into()),
                    }),
                    pts,
                    pts_count: 1,
                }
                .into(),
            ],
            users: vec![],
            chats: vec![],
            date: 124,
            seq: 0,
        }
        .into(),
    )
}

#[tokio::test]
async fn channel_only_live_update_skips_disk_staging_and_batch_retention() {
    use grammers_session::updates::MessageBoxes;
    let f = started().await;
    let mut machine = MessageBoxes::load(grammers_session::types::UpdatesState {
        pts: 10,
        qts: 40,
        date: 123,
        seq: 1,
        channels: vec![grammers_session::types::ChannelState { id: 77, pts: 5 }],
    });
    let _ =
        machine.apply_difference(tl::types::updates::DifferenceEmpty { date: 123, seq: 1 }.into());
    machine.end_channel_difference_for(
        77,
        grammers_session::updates::PrematureEndReason::TemporaryServerIssues,
    );
    let seeded = machine.durable_checkpoint().unwrap();
    {
        let mut core = f.ingress.core.lock().unwrap();
        let mut ledger = core.ledger.clone();
        ledger.checkpoint = Some(crate::storage::SecretRecord::new(seeded));
        let state = core.state.clone();
        core.persist(state, ledger).unwrap();
    }
    // Channel-only live updates bypass disk staging and batch retention; processing
    // advances the durable channel checkpoint once (1 commit, not 3).
    {
        use grammers_mtsender::DurableIngressHook;
        f.ingress
            .stage_live(2, &channel_live_update(77, 6))
            .unwrap();
    }
    assert!(!f.ingress.is_failed());
    assert!(
        f.ingress
            .core
            .lock()
            .unwrap()
            .ledger
            .pending_live()
            .unwrap()
            .is_empty(),
        "channel-only live update must not be persisted in ledger.inputs"
    );
    let (_tx, mut receiver) = super::super::test_fixture::receiver(&f.ingress, &f.pool).await;
    let delivered = tokio::time::timeout(std::time::Duration::from_secs(2), receiver.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delivered.0.len(), 1);
    assert!(!f.ingress.is_failed());
    assert!(
        f.ingress.pending_batches().unwrap().is_empty(),
        "channel-only live update must not retain an IngressBatch"
    );
    let after = MessageBoxes::from_durable_checkpoint(&f.ingress.checkpoint().unwrap()).unwrap();
    assert_eq!(after.session_state().channels[0].pts, 6);
    drop(receiver);
    // Inject a disk fault before drop (matching machine_noop_commit_skips_redundant_disk_write)
    // to prove stage_live performs ZERO disk writes for channel-only updates and leaves the fault armed.
    f.ingress
        .core
        .lock()
        .unwrap()
        .backend
        .fail_next_commit(crate::storage::CommitFault::BeforeReplace);
    {
        use grammers_mtsender::DurableIngressHook;
        f.ingress
            .stage_live(2, &channel_live_update(77, 7))
            .unwrap();
    }
    assert!(!f.ingress.is_failed());
    assert!(
        f.ingress
            .core
            .lock()
            .unwrap()
            .ledger
            .pending_live()
            .unwrap()
            .is_empty(),
        "channel-only live update must not be persisted in ledger.inputs"
    );
    let manual = {
        use crate::storage::Storage;
        let mut core = f.ingress.core.lock().unwrap();
        let state = core.state.clone();
        core.backend.commit(&state)
    };
    assert!(
        manual.is_err(),
        "BeforeReplace fault must remain armed after volatile stage_live"
    );
}

#[tokio::test]
async fn unresumable_closed_tombstone_retires_late_encryption_and_message_rows() {
    let f = started().await;
    install(&f, 7);
    f.manager.close(7).await.unwrap();
    let pause = f.manager.pause_status(7).unwrap();
    assert!(pause.paused);
    assert!(!pause.resumable);
    let discarded = tl::types::UpdateEncryption {
        chat: tl::types::EncryptedChatDiscarded {
            history_deleted: false,
            id: 7,
        }
        .into(),
        date: 124,
    }
    .into();
    capture(
        &f,
        vec![discarded, update(7, 41, 81, frame(0, 81, "late message"))],
        2,
    )
    .await;
    assert_eq!(f.ingress.pending_batches().unwrap().len(), 1);
    soon(f.manager.drain_ingress()).await.unwrap();
    assert!(
        f.ingress.pending_batches().unwrap().is_empty(),
        "unresumable closed tombstone must retire late encryption and message rows"
    );
    soon(f.manager.stop()).await.unwrap();
}

#[test]
fn channel_only_classifiers_exclude_secret_and_account_updates() {
    use super::super::ledger::{is_channel_only_live, is_channel_only_update};
    let ch = channel_live_update(77, 6);
    assert!(is_channel_only_live(&ch));
    assert!(!is_channel_only_live(&envelope(vec![], 0)));
    assert!(!is_channel_only_live(&envelope(
        vec![nonsecret_update(1)],
        2
    )));
    let enc = tl::types::UpdateEncryption {
        chat: tl::types::EncryptedChatDiscarded {
            history_deleted: false,
            id: 7,
        }
        .into(),
        date: 124,
    }
    .into();
    assert!(!is_channel_only_update(&enc));
    assert!(!is_channel_only_update(&update(7, 41, 81, vec![])));
    assert!(!is_channel_only_update(&nonsecret_update(1)));
}

#[tokio::test]
async fn captured_channel_only_live_updates_bypass_disk_and_preserve_fifo_order() {
    use grammers_mtsender::DurableIngressHook;
    use grammers_session::updates::UpdatesLike;
    use grammers_tl_types::Serializable;
    let f = started().await;
    let wrap_captured = |pts: i32| {
        let UpdatesLike::Updates(inner) = channel_live_update(77, pts) else {
            panic!("expected UpdatesLike::Updates");
        };
        UpdatesLike::captured(inner.to_bytes(), None)
    };
    let c6 = wrap_captured(6);
    let c7 = wrap_captured(7);
    assert!(super::super::ledger::is_channel_only_live(&c6));
    assert!(super::super::ledger::is_channel_only_live(&c7));

    f.ingress
        .core
        .lock()
        .unwrap()
        .backend
        .fail_next_commit(crate::storage::CommitFault::BeforeReplace);
    f.ingress.stage_live(2, &c6).unwrap();
    f.ingress.stage_live(2, &c7).unwrap();
    assert!(!f.ingress.is_failed());
    assert!(
        f.ingress
            .core
            .lock()
            .unwrap()
            .ledger
            .pending_live()
            .unwrap()
            .is_empty(),
        "captured channel-only live updates must not be persisted in ledger.inputs"
    );
    // Drain one volatile item per pending_live() call in FIFO order without dropping item 2.
    let first = f.ingress.pending_live().unwrap();
    let second = f.ingress.pending_live().unwrap();
    let third = f.ingress.pending_live().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert!(third.is_empty());
    let pts_of = |item: &UpdatesLike| match item {
        UpdatesLike::Captured(c) => match c.update.as_ref() {
            UpdatesLike::Updates(tl::enums::Updates::Updates(u)) => match &u.updates[0] {
                tl::enums::Update::NewChannelMessage(m) => m.pts,
                _ => panic!("expected NewChannelMessage"),
            },
            _ => panic!("expected Updates"),
        },
        _ => panic!("expected Captured"),
    };
    assert_eq!(pts_of(&first[0]), 6);
    assert_eq!(pts_of(&second[0]), 7);
}
