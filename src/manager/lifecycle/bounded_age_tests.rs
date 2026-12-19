#![allow(clippy::unwrap_used)]
use crate::{error::Error, manager::Options, test_support::support};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use support::*;
#[path = "../../../tests/support_manager/bounded.rs"]
mod bounded;
use bounded::*;

#[tokio::test]
async fn custody_age_pause_preserves_original_obligation() {
    partial_pause_failure_still_cancels_committed_chat().await;
    let mut quota = limits();
    quota.age_seconds = 0.2;
    let (a, b, world, id) = pair(TestStorage::default(), quota, Options::default()).await;
    b.send_message(id, "age", None, None).await.unwrap();
    pump(&a, &b, &world).await;
    let before = a.pending_relay_deliveries(id).unwrap();
    a.check_custody_at(crate::custody::now().unwrap() + 250)
        .unwrap();
    assert!(a.pause_status(id).unwrap().paused);
    let after = a.pending_relay_deliveries(id).unwrap();
    assert_eq!(after[0].seq_no, before[0].seq_no);
    assert_eq!(after[0].message.body, before[0].message.body);
    assert!(world.lock().unwrap().discards.is_empty());
    a.acknowledge_delivery(id, after[0].seq_no).unwrap();
    assert!(a.pending_relay_deliveries(id).unwrap().is_empty());
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
async fn partial_pause_failure_still_cancels_committed_chat() {
    use std::sync::{Mutex, atomic::AtomicUsize};
    let storage = TestStorage::default();
    let mut quota = limits();
    quota.age_seconds = 2.0;
    let (a, b, world, first) = pair(storage.clone(), quota, Options::default()).await;
    let second = a.create(peer(2000)).await.unwrap().id;
    pump(&a, &b, &world).await;
    b.accept(second).await.unwrap();
    pump(&a, &b, &world).await;
    assert!(first < second);
    let entered = Arc::new(AtomicUsize::new(0));
    let running = entered.clone();
    let cleaned = Arc::new(Mutex::new(Vec::new()));
    let done = cleaned.clone();
    a.on_async_with_cleanup(
        "MessageReceived",
        "custody_failure",
        move |_| {
            let entered = running.clone();
            async move {
                entered.fetch_add(1, Ordering::AcqRel);
                std::future::pending::<numera_grammers_secret_chat::error::Result<()>>().await
            }
        },
        move |event| {
            let done = done.clone();
            async move {
                if let numera_grammers_secret_chat::manager::Event::MessageReceived(message) = event
                {
                    done.lock().unwrap().push(message.chat_id);
                }
                Ok(())
            }
        },
    )
    .unwrap();
    b.send_message(first, "first owed", None, None)
        .await
        .unwrap();
    b.send_message(second, "second owed", None, None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while entered.load(Ordering::Acquire) != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let before = a.pending_relay_deliveries(first).unwrap();
    let expired_at = crate::custody::now().unwrap() + 2100;
    storage.fail_on_commit.store(
        storage.commits.load(Ordering::Acquire) + 2,
        Ordering::Release,
    );
    assert!(matches!(
        a.check_custody_at(expired_at),
        Err(Error::Storage)
    ));
    assert!(a.pause_status(first).unwrap().paused);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), async {
            while !cleaned.lock().unwrap().contains(&first) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_ok(),
        "a later failed pause must not skip cancellation of the already committed paused chat"
    );
    assert_eq!(
        storage.state.lock().unwrap().as_ref().unwrap().chats[&first]
            .deliveries
            .values()
            .next()
            .unwrap()
            .body,
        before[0].message.body
    );
    storage.fail_on_commit.store(0, Ordering::Release);
    a.check_custody().unwrap();
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
