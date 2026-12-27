#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    dh::DhConfig,
    error::{Error, Result},
    files::{FileKey, encrypt_file},
    manager::{
        BatchFileItem, Options, RpcFailure, SecretChatManager, SendFileOptions, Sent, Transport,
        transport::BoxFuture,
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
            self.shared
                .lock()
                .unwrap()
                .sent_order
                .push(effect.outgoing.random_id);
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
        _reference: &'a MediaReference,
        _maximum: usize,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async { Err(Error::Media) })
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
    (a, b, shared, created.id)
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

#[tokio::test]
async fn send_files_batch_overlaps_uploads_and_preserves_strict_order() {
    let (a, b, shared, id) = setup_pair(None).await;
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
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test]
async fn save_files_concurrent_respects_semaphore_and_order() {
    let (a, b, shared, id) = setup_pair(None).await;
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

#[tokio::test]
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
    let (a, b, shared, id) = setup_pair(Some(policy)).await;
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
    let (a, b, shared, id) = setup_pair(Some(policy)).await;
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
    let (a, b, _shared, id) = setup_pair(None).await;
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
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

fn mp4_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    out
}

fn sample_mp4_bytes(duration_ms: u32, w: u32, h: u32) -> Vec<u8> {
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&duration_ms.to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[76..80].copy_from_slice(&(w << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(h << 16).to_be_bytes());
    let mut moov = mp4_box(b"mvhd", &mvhd);
    moov.extend_from_slice(&mp4_box(b"trak", &mp4_box(b"tkhd", &tkhd)));
    let mut bytes = mp4_box(b"ftyp", b"isom\0\0\x02\0isom");
    bytes.extend_from_slice(&mp4_box(b"moov", &moov));
    bytes
}

fn sample_ogg_opus_bytes(seconds: u64) -> Vec<u8> {
    let page = |flags: u8, granule: u64, payload: &[u8]| -> Vec<u8> {
        let mut p = Vec::with_capacity(28 + payload.len());
        p.extend_from_slice(b"OggS");
        p.push(0);
        p.push(flags);
        p.extend_from_slice(&granule.to_le_bytes());
        p.extend_from_slice(&[1, 2, 3, 4]);
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.push(1);
        p.push(payload.len() as u8);
        p.extend_from_slice(payload);
        p
    };
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend_from_slice(&312u16.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0u16.to_le_bytes());
    head.push(0);
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags.extend_from_slice(&0u32.to_le_bytes());
    let mut bytes = page(0x02, 0, &head);
    bytes.extend_from_slice(&page(0x00, 0, &tags));
    bytes.extend_from_slice(&page(0x04, seconds * 48_000 + 312, &[0x44; 32]));
    bytes
}

async fn drain_peer_updates(
    shared: &Arc<Mutex<Shared>>,
    peer: &SecretChatManager<MemoryStorage, FakeNet>,
) {
    loop {
        let next = {
            let mut s = shared.lock().unwrap();
            s.updates.get_mut(&2002).and_then(VecDeque::pop_front)
        };
        let Some(u) = next else { break };
        peer.handle_update(&u).await;
    }
}

#[tokio::test]
async fn video_note_auto_sniffs_mp4_duration_and_dimensions() {
    use numera_grammers_secret_chat::{enums, media::MediaKind};
    let (a, b, shared, id) = setup_pair(None).await;
    let mp4 = sample_mp4_bytes(7_400, 480, 480);

    let mut zero_meta = SendFileOptions {
        kind: Some(MediaKind::VideoNote),
        ..Default::default()
    };
    zero_meta.metadata.duration = Some(0);
    a.send_file(
        id,
        FileSource::bytes(mp4.clone(), "round.mp4").unwrap(),
        zero_meta,
    )
    .await
    .unwrap();

    let mut batch_meta = SendFileOptions {
        kind: Some(MediaKind::VideoNote),
        ..Default::default()
    };
    batch_meta.metadata.duration = Some(0);
    a.send_files_batch(
        id,
        vec![BatchFileItem {
            source: FileSource::bytes(mp4, "round-batch.mp4").unwrap(),
            options: batch_meta,
        }],
    )
    .await
    .unwrap();

    drain_peer_updates(&shared, &b).await;
    let history = b.read_history(id, 10).unwrap();
    assert_eq!(history.len(), 2);
    for msg in history {
        let Some(enums::DecryptedMessageMedia::Document(doc)) = msg.media else {
            panic!("expected document media for video note");
        };
        assert!(!doc.attributes.iter().any(|attr| matches!(
            attr,
            enums::DocumentAttribute::Filename(_) | enums::DocumentAttribute::Audio(_)
        )));
        let video = doc
            .attributes
            .iter()
            .find_map(|attr| match attr {
                enums::DocumentAttribute::Video(v) => Some(v),
                _ => None,
            })
            .expect("DocumentAttributeVideo");
        assert!(video.round_message);
        assert_eq!(video.duration, 7);
        assert_eq!((video.w, video.h), (480, 480));
    }
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test]
async fn voice_note_auto_sniffs_duration_and_waveform_when_zero() {
    use numera_grammers_secret_chat::{enums, media::MediaKind};
    let (a, b, shared, id) = setup_pair(None).await;
    let ogg = sample_ogg_opus_bytes(9);

    let mut zero_voice = SendFileOptions {
        kind: Some(MediaKind::VoiceNote),
        ..Default::default()
    };
    zero_voice.metadata.duration = Some(0);
    a.send_file(id, FileSource::bytes(ogg, "voice.ogg").unwrap(), zero_voice)
        .await
        .unwrap();

    drain_peer_updates(&shared, &b).await;
    let history = b.read_history(id, 10).unwrap();
    assert_eq!(history.len(), 1);
    let Some(enums::DecryptedMessageMedia::Document(doc)) = &history[0].media else {
        panic!("expected document media for voice note");
    };
    assert!(
        !doc.attributes
            .iter()
            .any(|attr| matches!(attr, enums::DocumentAttribute::Filename(_)))
    );
    let audio = doc
        .attributes
        .iter()
        .find_map(|attr| match attr {
            enums::DocumentAttribute::Audio(a) => Some(a),
            _ => None,
        })
        .expect("DocumentAttributeAudio");
    assert!(audio.voice);
    assert_eq!(audio.duration, 9);
    assert!(audio.title.is_none());
    assert!(audio.performer.is_none());
    assert_eq!(audio.waveform.as_ref().map(Vec::len), Some(63));
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
