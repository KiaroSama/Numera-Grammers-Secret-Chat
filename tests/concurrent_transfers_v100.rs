#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    dh::DhConfig,
    enums,
    error::{Error, Result},
    files::{FileKey, encrypt_file},
    manager::{
        BatchFileItem, Event, MessageReceived, Options, RpcFailure, SecretChatManager,
        SendFileOptions, Sent, Transport, transport::BoxFuture,
    },
    media::{FileSource, MediaReference, SourceReader, TransferConfig},
    protocol::SendEffect,
    storage::{MemoryStorage, RuntimePolicy, State, Storage, StoreMode},
    types,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct Shared {
    next_id: i32,
    next_file: i64,
    requests: BTreeMap<i32, (i64, i64, Vec<u8>)>,
    updates: BTreeMap<i64, VecDeque<tl::enums::Update>>,
    files: BTreeMap<i64, Vec<u8>>,
    fingerprints: BTreeMap<i64, i32>,
    sent_order: Vec<i64>,
    active_uploads: Arc<AtomicUsize>,
    max_active_uploads: Arc<AtomicUsize>,
    active_downloads: Arc<AtomicUsize>,
    max_active_downloads: Arc<AtomicUsize>,
    upload_delays_ms: VecDeque<u64>,
    download_delay_ms: u64,
    stalled_upload: bool,
    progress_upload_steps: usize,
    progress_step_ms: u64,
}

#[derive(Clone)]
struct FakeNet {
    user: i64,
    shared: Arc<Mutex<Shared>>,
}

impl FakeNet {
    fn pair() -> (Self, Self) {
        let shared = Arc::new(Mutex::new(Shared {
            next_id: 11,
            next_file: 100,
            ..Default::default()
        }));
        (
            Self {
                user: 1001,
                shared: Arc::clone(&shared),
            },
            Self { user: 2002, shared },
        )
    }
}

fn dh_prime() -> Vec<u8> {
    hex::decode(concat!(
        "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74",
        "020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437",
        "4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED",
        "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF05",
        "98DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB",
        "9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B",
        "E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF695581718",
        "3995497CEA956AE515D2261898FA051015728E5A8AACAA68FFFFFFFFFFFFFFFF"
    ))
    .unwrap()
}

struct ActiveGuard(Arc<AtomicUsize>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn bump_max(active: &Arc<AtomicUsize>, max: &Arc<AtomicUsize>) -> ActiveGuard {
    let now = active.fetch_add(1, Ordering::AcqRel) + 1;
    let mut prev = max.load(Ordering::Acquire);
    while now > prev {
        match max.compare_exchange_weak(prev, now, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(actual) => prev = actual,
        }
    }
    ActiveGuard(Arc::clone(active))
}

impl Transport for FakeNet {
    fn dh_config(&self) -> BoxFuture<'_, Result<DhConfig>> {
        Box::pin(async { DhConfig::new(2, &dh_prime()) })
    }
    fn request(
        &self,
        user: tl::enums::InputUser,
        _random_id: i32,
        g_a: Vec<u8>,
    ) -> BoxFuture<'_, std::result::Result<tl::enums::EncryptedChat, RpcFailure>> {
        Box::pin(async move {
            let tl::enums::InputUser::User(peer) = user else {
                return Err(RpcFailure::Permanent);
            };
            let mut s = self.shared.lock().unwrap();
            let id = s.next_id;
            s.next_id += 1;
            s.requests
                .insert(id, (self.user, peer.user_id, g_a.clone()));
            s.updates.entry(peer.user_id).or_default().push_back(
                tl::types::UpdateEncryption {
                    chat: tl::types::EncryptedChatRequested {
                        folder_id: None,
                        id,
                        access_hash: 88,
                        date: 1,
                        admin_id: self.user,
                        participant_id: peer.user_id,
                        g_a,
                    }
                    .into(),
                    date: 1,
                }
                .into(),
            );
            Ok(tl::types::EncryptedChatWaiting {
                id,
                access_hash: 88,
                date: 1,
                admin_id: self.user,
                participant_id: peer.user_id,
            }
            .into())
        })
    }
    fn accept(
        &self,
        id: i32,
        _access: i64,
        g_b: Vec<u8>,
        key_fingerprint: i64,
    ) -> BoxFuture<'_, std::result::Result<tl::enums::EncryptedChat, RpcFailure>> {
        Box::pin(async move {
            let mut s = self.shared.lock().unwrap();
            let (admin_id, participant_id, g_a) = s.requests[&id].clone();
            let chat: tl::enums::EncryptedChat = tl::types::EncryptedChat {
                id,
                access_hash: 88,
                date: 1,
                admin_id,
                participant_id,
                g_a_or_b: g_a,
                key_fingerprint,
            }
            .into();
            let to_admin: tl::enums::EncryptedChat = tl::types::EncryptedChat {
                id,
                access_hash: 88,
                date: 1,
                admin_id,
                participant_id,
                g_a_or_b: g_b,
                key_fingerprint,
            }
            .into();
            s.updates.entry(admin_id).or_default().push_back(
                tl::types::UpdateEncryption {
                    chat: to_admin,
                    date: 1,
                }
                .into(),
            );
            Ok(chat)
        })
    }
    fn discard(&self, _id: i32, _delete_history: bool) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn send<'a>(
        &'a self,
        effect: &'a SendEffect,
    ) -> BoxFuture<'a, std::result::Result<Sent, RpcFailure>> {
        Box::pin(async move {
            use grammers_tl_types::Deserializable;
            let mut s = self.shared.lock().unwrap();
            s.sent_order.push(effect.outgoing.random_id);
            let peer = if self.user == 1001 { 2002 } else { 1001 };
            let file = match effect
                .outgoing
                .file
                .as_deref()
                .and_then(|b| tl::enums::InputEncryptedFile::from_bytes(b).ok())
            {
                Some(tl::enums::InputEncryptedFile::Uploaded(f)) => {
                    let sz = s.files.get(&f.id).map_or(0, Vec::len) as i64;
                    let fp = *s.fingerprints.get(&f.id).unwrap_or(&f.key_fingerprint);
                    tl::types::EncryptedFile {
                        id: f.id,
                        access_hash: 1,
                        size: sz,
                        dc_id: 2,
                        key_fingerprint: fp,
                    }
                    .into()
                }
                _ => tl::enums::EncryptedFile::Empty,
            };
            let qts = s.sent_order.len() as i32;
            s.updates.entry(peer).or_default().push_back(
                tl::types::UpdateNewEncryptedMessage {
                    message: tl::types::EncryptedMessage {
                        random_id: effect.outgoing.random_id,
                        chat_id: effect.chat_id,
                        date: 12,
                        bytes: effect.outgoing.frame.clone(),
                        file,
                    }
                    .into(),
                    qts,
                }
                .into(),
            );
            Ok(Sent::default())
        })
    }
    fn upload<'a>(
        &'a self,
        source: &'a mut SourceReader,
        key: &'a FileKey,
    ) -> BoxFuture<'a, Result<tl::enums::InputEncryptedFile>> {
        let shared = Arc::clone(&self.shared);
        Box::pin(async move {
            let (active, max, delay, stalled, steps, step_ms) = {
                let mut s = shared.lock().unwrap();
                (
                    Arc::clone(&s.active_uploads),
                    Arc::clone(&s.max_active_uploads),
                    s.upload_delays_ms.pop_front().unwrap_or(0),
                    s.stalled_upload,
                    s.progress_upload_steps,
                    s.progress_step_ms,
                )
            };
            let _guard = bump_max(&active, &max);
            if stalled {
                tokio::time::sleep(Duration::from_secs(10)).await;
                return Err(Error::Transport);
            }
            for _ in 0..steps {
                tokio::time::sleep(Duration::from_millis(step_ms)).await;
                numera_grammers_secret_chat::media::note_transfer_progress();
            }
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let size = source.size;
            let mut plain = Vec::new();
            std::io::Read::read_to_end(source.reader(), &mut plain).map_err(|_| Error::Media)?;
            let mut cipher = Vec::new();
            encrypt_file(&mut Cursor::new(&plain), &mut cipher, size, key)?;
            let mut s = shared.lock().unwrap();
            let id = s.next_file;
            s.next_file += 1;
            s.files.insert(id, cipher);
            s.fingerprints.insert(id, key.fingerprint());
            Ok(tl::types::InputEncryptedFileUploaded {
                id,
                parts: 1,
                md5_checksum: "0".repeat(32),
                key_fingerprint: key.fingerprint(),
            }
            .into())
        })
    }
    fn download_bytes<'a>(
        &'a self,
        reference: &'a MediaReference,
        maximum: usize,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        let shared = Arc::clone(&self.shared);
        let reference = reference.clone();
        Box::pin(async move {
            let cipher = shared
                .lock()
                .unwrap()
                .files
                .get(&reference.file_id)
                .cloned()
                .ok_or(Error::Media)?;
            let parts = reference.validate()?;
            let mut out = Vec::new();
            numera_grammers_secret_chat::files::decrypt_file(
                &mut Cursor::new(&cipher),
                &mut out,
                parts.size,
                &parts.key,
            )?;
            if out.len() > maximum {
                return Err(Error::Media);
            }
            Ok(out)
        })
    }
    fn download<'a>(
        &'a self,
        reference: &'a MediaReference,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<PathBuf>> {
        let shared = Arc::clone(&self.shared);
        let reference = reference.clone();
        let path = path.to_owned();
        Box::pin(async move {
            let (active, max, delay, cipher) = {
                let s = shared.lock().unwrap();
                (
                    Arc::clone(&s.active_downloads),
                    Arc::clone(&s.max_active_downloads),
                    s.download_delay_ms,
                    s.files
                        .get(&reference.file_id)
                        .cloned()
                        .ok_or(Error::Media)?,
                )
            };
            let _guard = bump_max(&active, &max);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let parts = reference.validate()?;
            numera_grammers_secret_chat::files::save_file(
                &mut Cursor::new(&cipher),
                &path,
                parts.size,
                &parts.key,
                reference.key_fingerprint,
            )?;
            Ok(path)
        })
    }
}

struct PolicyStorage {
    inner: MemoryStorage,
    policy: Option<RuntimePolicy>,
}

impl Storage for PolicyStorage {
    fn runtime_policy(&self) -> Option<RuntimePolicy> {
        self.policy
    }
    fn load(&self) -> Result<Option<State>> {
        self.inner.load()
    }
    fn commit(&mut self, state: &State) -> Result<()> {
        self.inner.commit(state)
    }
}

async fn setup_pair(
    policy: Option<RuntimePolicy>,
) -> (
    SecretChatManager<PolicyStorage, FakeNet>,
    SecretChatManager<MemoryStorage, FakeNet>,
    Arc<Mutex<Shared>>,
    Arc<Mutex<Vec<MessageReceived>>>,
    i32,
) {
    let (ta, tb) = FakeNet::pair();
    let shared = Arc::clone(&ta.shared);
    let mut inner = MemoryStorage::default();
    if policy.is_some() {
        let mut state = State::empty("11".repeat(32)).unwrap();
        state.mode = StoreMode::Bounded;
        inner.commit(&state).unwrap();
    }
    let storage_a = PolicyStorage { inner, policy };
    let a = SecretChatManager::new(ta, storage_a, "11".repeat(32), Options::default()).unwrap();
    let b = SecretChatManager::new(
        tb,
        MemoryStorage::default(),
        "22".repeat(32),
        Options::default(),
    )
    .unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let rx_sink = Arc::clone(&received);
    b.on("MessageReceived", "collect", move |ev| {
        if let Event::MessageReceived(msg) = ev {
            rx_sink.lock().unwrap().push(*msg);
        }
        Ok(())
    })
    .unwrap();
    a.start().await.unwrap();
    b.start().await.unwrap();
    let created = a
        .create(
            tl::types::InputUser {
                user_id: 2002,
                access_hash: 0,
            }
            .into(),
        )
        .await
        .unwrap();
    loop {
        let next = {
            let mut s = shared.lock().unwrap();
            s.updates.get_mut(&2002).and_then(VecDeque::pop_front)
        };
        let Some(u) = next else { break };
        b.handle_update(&u).await;
    }
    b.accept(created.id).await.unwrap();
    loop {
        let next = {
            let mut s = shared.lock().unwrap();
            s.updates.get_mut(&1001).and_then(VecDeque::pop_front)
        };
        let Some(u) = next else { break };
        a.handle_update(&u).await;
    }
    (a, b, shared, received, created.id)
}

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
