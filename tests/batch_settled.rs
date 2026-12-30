#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;

use numera_grammers_secret_chat::{
    error::Error,
    manager::{BatchFileItem, Event, MessageReceived, SendFileOptions},
    media::FileSource,
};
use std::sync::{Arc, Mutex};
use support::*;

fn collect(manager: &Manager) -> Arc<Mutex<Vec<MessageReceived>>> {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    manager
        .on("MessageReceived", "collect_settled", move |event| {
            if let Event::MessageReceived(message) = event {
                sink.lock().unwrap().push(*message);
            }
            Ok(())
        })
        .unwrap();
    records
}

#[tokio::test]
async fn send_files_batch_settled_isolates_item_errors_and_preserves_order() {
    let (a, b, world, id) = established().await;
    let received = collect(&b);

    // Empty input returns empty vec immediately.
    assert!(
        a.send_files_batch_settled(id, vec![])
            .await
            .unwrap()
            .is_empty()
    );

    let items = vec![
        BatchFileItem {
            source: FileSource::Bytes {
                data: b"zero".to_vec(),
                name: "zero.txt".into(),
            },
            options: SendFileOptions {
                caption: "item-0".into(),
                ..Default::default()
            },
        },
        // Phase 1 error: negative TTL.
        BatchFileItem {
            source: FileSource::Bytes {
                data: b"bad-ttl".to_vec(),
                name: "bad.txt".into(),
            },
            options: SendFileOptions {
                ttl: Some(-5),
                ..Default::default()
            },
        },
        // Phase 1 error: empty name.
        BatchFileItem {
            source: FileSource::Bytes {
                data: b"empty-name".to_vec(),
                name: String::new(),
            },
            options: SendFileOptions::default(),
        },
        BatchFileItem {
            source: FileSource::Bytes {
                data: b"three".to_vec(),
                name: "three.txt".into(),
            },
            options: SendFileOptions {
                caption: "item-3".into(),
                ..Default::default()
            },
        },
    ];
    let outcomes = a.send_files_batch_settled(id, items).await.unwrap();
    assert_eq!(outcomes.len(), 4);
    assert!(outcomes[0].is_ok());
    assert_eq!(outcomes[1], Err(Error::MediaField { field: "ttl" }));
    assert!(outcomes[2].is_err());
    assert!(outcomes[3].is_ok());

    pump(&a, &b, &world).await;
    let msgs = received.lock().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].text, "item-0");
    assert_eq!(msgs[1].text, "item-3");
}

#[tokio::test]
async fn save_files_concurrent_settled_returns_aligned_results() {
    let (a, b, world, id) = established().await;
    let received = collect(&b);
    a.send_file(
        id,
        FileSource::Bytes {
            data: b"alpha".to_vec(),
            name: "alpha.bin".into(),
        },
        SendFileOptions::default(),
    )
    .await
    .unwrap();
    a.send_file(
        id,
        FileSource::Bytes {
            data: b"omega".to_vec(),
            name: "omega.bin".into(),
        },
        SendFileOptions::default(),
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let (r0, r1) = {
        let msgs = received.lock().unwrap();
        (
            msgs[0].media_reference.clone().unwrap(),
            msgs[1].media_reference.clone().unwrap(),
        )
    };

    let dir = tempfile::tempdir().unwrap();
    let p0 = dir.path().join("alpha.bin");
    let p1 = dir.path().join("omega.bin");
    let res = b
        .save_files_concurrent_settled(vec![(r0, p0.clone()), (r1, p1.clone())])
        .await;
    assert_eq!(res.len(), 2);
    assert_eq!(res[0].as_deref(), Ok(p0.as_path()));
    assert_eq!(res[1].as_deref(), Ok(p1.as_path()));
    assert_eq!(std::fs::read(&p0).unwrap(), b"alpha");
    assert_eq!(std::fs::read(&p1).unwrap(), b"omega");
}
