#[tokio::test]
async fn too_long_difference_advances_cloud_pts_while_preserving_held_qts_frontier() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let req = request(40).to_bytes();
    let response: tl::enums::updates::Difference =
        tl::types::updates::DifferenceTooLong { pts: 100 }.into();
    let permit = ingress.guard_request(2, &req).unwrap();
    ingress
        .guard_result(permit, 2, &req, &response.to_bytes())
        .unwrap();
    let state = MessageBoxes::from_durable_checkpoint(&ingress.checkpoint().unwrap())
        .unwrap()
        .session_state();
    assert_eq!(state.pts, 100);
    assert_eq!(state.qts, 40);
    let ack_held = ingress
        .guard_request(
            2,
            &tl::functions::messages::ReceivedQueue { max_qts: 40 }.to_bytes(),
        )
        .unwrap();
    ingress.cancel_request(ack_held);
    assert!(
        ingress
            .guard_request(
                2,
                &tl::functions::messages::ReceivedQueue { max_qts: 41 }.to_bytes(),
            )
            .is_err()
    );
    let mut next_req = request(40);
    next_req.pts = 100;
    let next_permit = ingress.guard_request(2, &next_req.to_bytes()).unwrap();
    ingress.cancel_request(next_permit);
    ingress.prune_completed().unwrap();
    assert!(ingress.pending_batches().unwrap().is_empty());
}
#[tokio::test]
async fn too_long_difference_fences_without_replacing_held_frontier() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let request = request(40).to_bytes();
    let response: tl::enums::updates::Difference =
        tl::types::updates::DifferenceTooLong { pts: 9 }.into();
    let permit = ingress.guard_request(2, &request).unwrap();
    assert!(
        ingress
            .guard_result(permit, 2, &request, &response.to_bytes())
            .is_err()
    );
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(ingress.pending_batches().unwrap().is_empty());
    assert!(
        ingress
            .guard_request(
                2,
                &tl::functions::messages::ReceivedQueue { max_qts: 40 }.to_bytes()
            )
            .is_err()
    );
}

async fn durable_raw_ingress_survives_absent_volatile_forwarding() {
    let (_dir, ingress, pool) = fixture(32).await;
    let (_tx, mut receiver) = receiver(&ingress, &pool).await;
    ingress
        .stage_live(
            2,
            &live(41, 2, b"owed before any volatile queue delivery".to_vec()),
        )
        .unwrap();
    assert_eq!(
        MessageBoxes::from_durable_checkpoint(&ingress.checkpoint().unwrap())
            .unwrap()
            .session_state()
            .qts,
        40
    );
    let output = tokio::time::timeout(Duration::from_secs(1), receiver.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output.0.len(), 1);
    assert_eq!(ingress.pending_batches().unwrap().len(), 1);
    assert_eq!(
        MessageBoxes::from_durable_checkpoint(&ingress.checkpoint().unwrap())
            .unwrap()
            .session_state()
            .qts,
        41
    );
}

#[tokio::test]
async fn corrupt_declared_frontier_cannot_authorize_acknowledgment_after_batch_pruning() {
    failed_protocol_write_preserves_exact_receipt_for_reconstruction().await;
    let (dir, ingress, pool) = fixture(32).await;
    let mut protocol = protocol(&ingress);
    let (tx, mut receiver) = receiver(&ingress, &pool).await;
    let frame = frame();
    capture(&mut receiver, &tx, live(41, 2, frame.clone())).await;
    let id = ingress.pending_batches().unwrap()[0].id;
    ingress
        .apply(id, 0, async { protocol.receive(7, &frame, None, 124) })
        .await
        .unwrap()
        .unwrap();
    ingress.prune_completed().unwrap();
    assert!(ingress.pending_batches().unwrap().is_empty());
    let binding = ingress.binding().unwrap();
    {
        let mut core = ingress.core.lock().unwrap();
        let mut state = core.backend.load().unwrap().unwrap();
        let mut ledger: serde_json::Value =
            serde_json::from_slice(state.private_records[super::ledger::RECORD].as_bytes())
                .unwrap();
        let mut bad = MessageBoxes::new();
        bad.set_state(tl::types::updates::State {
            pts: 10,
            qts: 99,
            date: 124,
            seq: 2,
            unread_count: 0,
        });
        ledger["checkpoint"] = hex::encode(bad.durable_checkpoint().unwrap()).into();
        state.private_records.insert(
            super::ledger::RECORD.into(),
            crate::storage::SecretRecord::new(serde_json::to_vec(&ledger).unwrap()),
        );
        core.backend.commit(&state).unwrap();
    }
    drop(receiver);
    drop(protocol);
    drop(pool);
    drop(ingress);
    let restored = EncryptedIngressStorage::open(
        dir.path().join("state/custody.bin"),
        [9; 32],
        binding.clone(),
        1024 * 1024,
    )
    .unwrap();
    assert!(
        DurableIngress::new(
            restored,
            IngressLimits::new(32, 1024 * 1024, 3600.0).unwrap()
        )
        .is_err(),
        "unbacked declared qts must not become an acknowledgment frontier"
    );
    let mut restored = EncryptedIngressStorage::open(
        dir.path().join("state/custody.bin"),
        [9; 32],
        binding,
        1024 * 1024,
    )
    .unwrap();
    let mut state = restored.load().unwrap().unwrap();
    assert!(!state.chats.is_empty());
    state.private_records.remove(super::ledger::RECORD);
    restored.commit(&state).unwrap();
    assert!(
        DurableIngress::new(
            restored,
            IngressLimits::new(32, 1024 * 1024, 3600.0).unwrap()
        )
        .is_err(),
        "an existing protocol snapshot without its receipt journal must refuse a fresh baseline"
    );
}
#[tokio::test]
async fn zero_qts_difference_without_encrypted_messages_preserves_held_frontier() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let req = request(40).to_bytes();
    let response: tl::enums::updates::Difference = tl::types::updates::Difference {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        state: tl::types::updates::State {
            pts: 15,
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
    let state = MessageBoxes::from_durable_checkpoint(&ingress.checkpoint().unwrap())
        .unwrap()
        .session_state();
    assert_eq!(
        (state.pts, state.qts, state.date, state.seq),
        (15, 40, 124, 2)
    );
    assert!(!ingress.is_failed());
}
#[tokio::test]
async fn negative_difference_qts_and_direct_commit_rewind_still_refuse() {
    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let req = request(40).to_bytes();
    let negative: tl::enums::updates::Difference = tl::types::updates::Difference {
        topics: None,
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        state: tl::types::updates::State {
            pts: 15,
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
            .guard_result(permit, 2, &req, &negative.to_bytes())
            .is_err()
    );
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(ingress.is_failed());

    let (_dir, ingress, _pool) = fixture(32).await;
    let before = ingress.checkpoint().unwrap();
    let mut regressed_box = MessageBoxes::new();
    regressed_box.set_state(tl::types::updates::State {
        pts: 10,
        qts: 39,
        date: 124,
        seq: 2,
        unread_count: 0,
    });
    let after = regressed_box.durable_checkpoint().unwrap();
    assert!(
        ingress
            .commit(
                &before,
                &after,
                IngressReceiptKind::Difference,
                &[],
                &Default::default()
            )
            .is_err()
    );
    assert_eq!(ingress.checkpoint().unwrap(), before);
    assert!(ingress.is_failed());
}
