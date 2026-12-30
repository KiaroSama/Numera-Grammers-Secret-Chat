#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]
#[path = "support_concurrent/mod.rs"]
mod support;
use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    enums,
    error::Error,
    files::{FileKey, encrypt_file},
    manager::{BatchFileItem, SendFileOptions},
    media::{FileSource, MediaReference, TransferConfig},
    storage::RuntimePolicy,
    types,
};
use std::{collections::VecDeque, io::Cursor, sync::atomic::Ordering};
use support::setup_pair;

#[test]
fn transfer_config_clamps_bounds() {
    let defaults = TransferConfig::default();
    assert_eq!(defaults.upload_workers, 8);
    assert_eq!(defaults.download_workers, 8);
    assert_eq!(defaults.max_concurrent_transfers, 4);
    assert_eq!(defaults.part_retries, 3);
    assert_eq!(defaults.max_flood_wait_seconds, 30);
    let clamped = TransferConfig {
        upload_workers: 0,
        download_workers: 99,
        max_concurrent_transfers: 0,
        part_retries: 42,
        max_flood_wait_seconds: 999,
    }
    .sanitized();
    assert_eq!(clamped.upload_workers, 1);
    assert_eq!(clamped.download_workers, 16);
    assert_eq!(clamped.max_concurrent_transfers, 1);
    assert_eq!(clamped.part_retries, 8);
    assert_eq!(clamped.max_flood_wait_seconds, 120);
}

#[tokio::test(start_paused = true)]
async fn send_files_batch_overlaps_uploads_and_preserves_strict_order() {
    let (a, b, shared, received, id) = setup_pair(None).await;
    a.set_transfer_config(TransferConfig {
        max_concurrent_transfers: 4,
        ..Default::default()
    })
    .unwrap();
    {
        let mut s = shared.lock().unwrap();
        s.sent_order.clear();
        // Reverse completion delays so out-of-order upload finishes before index 0.
        s.upload_delays_ms = VecDeque::from(vec![160, 120, 90, 60, 30, 10]);
    }
    let items: Vec<_> = (0..6)
        .map(|i| BatchFileItem {
            source: FileSource::bytes(format!("payload-{i}").into_bytes(), format!("f{i}.bin"))
                .unwrap(),
            options: SendFileOptions {
                caption: format!("item-{i}"),
                ..Default::default()
            },
        })
        .collect();
    let ids = a.send_files_batch(id, items).await.unwrap();
    assert_eq!(ids.len(), 6);
    let max_active = shared
        .lock()
        .unwrap()
        .max_active_uploads
        .load(Ordering::Acquire);
    assert!(
        (2..=4).contains(&max_active),
        "expected concurrent uploads within 2..=4, got {max_active}"
    );
    assert_eq!(shared.lock().unwrap().sent_order, ids);
    loop {
        let next = {
            let mut s = shared.lock().unwrap();
            s.updates.get_mut(&2002).and_then(VecDeque::pop_front)
        };
        let Some(u) = next else { break };
        b.handle_update(&u).await;
    }
    let got = received.lock().unwrap().clone();
    assert_eq!(got.len(), 6);
    for (i, msg) in got.iter().enumerate() {
        assert_eq!(msg.random_id, ids[i]);
        let Some(types::DecryptedMessageMediaDocument { caption, .. }) =
            msg.media.as_ref().and_then(|m| match m {
                enums::DecryptedMessageMedia::Document(d) => Some(d),
                _ => None,
            })
        else {
            panic!("expected document at index {i}");
        };
        assert_eq!(caption, &format!("item-{i}"));
        let bytes = b.receive_message_file(msg).await.unwrap();
        assert_eq!(bytes, format!("payload-{i}").into_bytes());
    }
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn save_files_concurrent_respects_semaphore_and_order() {
    let (a, b, shared, _received, id) = setup_pair(None).await;
    a.set_transfer_config(TransferConfig {
        max_concurrent_transfers: 3,
        ..Default::default()
    })
    .unwrap();
    shared.lock().unwrap().download_delay_ms = 50;
    let dir = tempfile::tempdir().unwrap();
    let mut jobs = Vec::new();
    let mut expected = Vec::new();
    for i in 0..8 {
        let plain = format!("concurrent-download-{i}").into_bytes();
        let key = FileKey::generate().unwrap();
        let mut cipher = Vec::new();
        encrypt_file(
            &mut Cursor::new(&plain),
            &mut cipher,
            plain.len() as u64,
            &key,
        )
        .unwrap();
        let file_id = 500 + i as i64;
        {
            let mut s = shared.lock().unwrap();
            s.files.insert(file_id, cipher);
            s.fingerprints.insert(file_id, key.fingerprint());
        }
        let media = types::DecryptedMessageMediaDocument {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: plain.len() as i64,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: Vec::new(),
            caption: String::new(),
        }
        .into();
        let reference = MediaReference::new(
            id,
            &tl::types::EncryptedFile {
                id: file_id,
                access_hash: 1,
                size: plain.len() as i64,
                dc_id: 2,
                key_fingerprint: key.fingerprint(),
            },
            &media,
        )
        .unwrap();
        let dst = dir.path().join(format!("out-{i}.bin"));
        expected.push((dst.clone(), plain));
        jobs.push((reference, dst));
    }
    let saved = a.save_files_concurrent(jobs).await.unwrap();
    assert_eq!(saved.len(), 8);
    let max_active = shared
        .lock()
        .unwrap()
        .max_active_downloads
        .load(Ordering::Acquire);
    assert!(
        (2..=3).contains(&max_active),
        "expected concurrent downloads within 2..=3, got {max_active}"
    );
    for (idx, (dst, plain)) in expected.into_iter().enumerate() {
        assert_eq!(saved[idx], dst);
        assert_eq!(std::fs::read(&dst).unwrap(), plain);
    }
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn progress_timeout_allows_slow_progress_and_stops_stalls() {
    let policy = RuntimePolicy {
        operation_seconds: 0.25,
        cleanup_seconds: 2.0,
        tasks: 4,
        bytes: 64 * 1024 * 1024,
        chats: 16,
        records: 1024,
        frame_bytes: 1024 * 1024,
    };
    let (a, b, shared, _received, id) = setup_pair(Some(policy)).await;
    {
        let mut s = shared.lock().unwrap();
        s.progress_upload_steps = 5;
        s.progress_step_ms = 120; // 600ms total > 250ms window, progressing every 120ms.
    }
    a.send_file(
        id,
        FileSource::bytes(b"slow-progress".to_vec(), "slow.bin").unwrap(),
        SendFileOptions::default(),
    )
    .await
    .unwrap();
    {
        let mut s = shared.lock().unwrap();
        s.progress_upload_steps = 0;
        s.stalled_upload = true;
    }
    let err = a
        .send_file(
            id,
            FileSource::bytes(b"stalled".to_vec(), "stall.bin").unwrap(),
            SendFileOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Transport),
        "expected Transport timeout on pre-commit stall, got {err:?}"
    );
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test]
async fn large_disk_upload_and_single_permit_save_message_file() {
    let policy = RuntimePolicy {
        operation_seconds: 5.0,
        cleanup_seconds: 2.0,
        bytes: 4 * 1024 * 1024,
        tasks: 1,
        chats: 16,
        records: 1024,
        frame_bytes: 1024 * 1024,
    };
    let (a, b, shared, _received, id) = setup_pair(Some(policy)).await;
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.bin");
    // 1.5 MiB * 4 = 6 MiB > 4 MiB policy.bytes; must succeed via bounded streaming reservation.
    std::fs::write(&big, vec![0x55; 1536 * 1024]).unwrap();
    a.send_file(
        id,
        FileSource::Path {
            path: big,
            name: None,
        },
        SendFileOptions::default(),
    )
    .await
    .unwrap();
    // save_message_file must only consume 1 task permit (works with tasks: 1).
    let key = FileKey::generate().unwrap();
    let plain = b"single-permit-download".to_vec();
    let mut cipher = Vec::new();
    encrypt_file(
        &mut Cursor::new(&plain),
        &mut cipher,
        plain.len() as u64,
        &key,
    )
    .unwrap();
    {
        let mut s = shared.lock().unwrap();
        s.files.insert(900, cipher);
        s.fingerprints.insert(900, key.fingerprint());
    }
    let msg = numera_grammers_secret_chat::manager::MessageReceived {
        chat_id: id,
        random_id: 42,
        seq_no: 2,
        text: String::new(),
        entities: None,
        ttl: 0,
        reply_to: None,
        grouped_id: None,
        media: Some(
            types::DecryptedMessageMediaDocument {
                thumb: Vec::new(),
                thumb_w: 0,
                thumb_h: 0,
                mime_type: "application/octet-stream".into(),
                size: plain.len() as i64,
                key: key.key().to_vec(),
                iv: key.iv().to_vec(),
                attributes: Vec::new(),
                caption: String::new(),
            }
            .into(),
        ),
        file: Some(tl::types::EncryptedFile {
            id: 900,
            access_hash: 1,
            size: plain.len() as i64,
            dc_id: 2,
            key_fingerprint: key.fingerprint(),
        }),
        media_reference: None,
    };
    let dst = dir.path().join("saved.bin");
    a.save_message_file(&msg, &dst).await.unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), plain);
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test]
async fn batch_edge_cases_and_photo_sniffing() {
    let (a, b, shared, received, id) = setup_pair(None).await;
    assert!(a.send_files_batch(id, Vec::new()).await.unwrap().is_empty());
    assert!(
        a.save_files_concurrent(Vec::new())
            .await
            .unwrap()
            .is_empty()
    );

    let png = include_bytes!("../assets/tdexport/images/back.png").to_vec();
    let ids = a
        .send_files_batch(
            id,
            vec![BatchFileItem {
                source: FileSource::bytes(png, "icon.png").unwrap(),
                options: SendFileOptions::default(),
            }],
        )
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    loop {
        let next = {
            let mut s = shared.lock().unwrap();
            s.updates.get_mut(&2002).and_then(VecDeque::pop_front)
        };
        let Some(u) = next else { break };
        b.handle_update(&u).await;
    }
    let mut photo_seen = false;
    for msg in received.lock().unwrap().iter() {
        if let Some(enums::DecryptedMessageMedia::Photo(p)) = &msg.media {
            assert!(p.w > 0 && p.h > 0, "expected sniffed photo dims");
            #[cfg(feature = "desktop-export")]
            {
                assert!(!p.thumb.is_empty() && p.thumb.len() <= 6000);
                assert!(p.thumb_w > 0 && p.thumb_w <= 100);
                assert!(p.thumb_h > 0 && p.thumb_h <= 100);
            }
            photo_seen = true;
        }
    }
    assert!(photo_seen, "expected peer b to receive sniffed photo");
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
