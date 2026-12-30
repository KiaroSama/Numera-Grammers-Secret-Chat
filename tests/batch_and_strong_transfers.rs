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
    media::{FileSource, MediaKind, MediaReference, SourceReader},
    protocol::SendEffect,
    storage::{MemoryStorage, RuntimePolicy, State, Storage, StoreMode},
    types,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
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
    upload_calls: usize,
    fail_upload_index: Option<usize>,
    send_calls: usize,
    fail_send_after: Option<usize>,
    fail_download_file_id: Option<i64>,
    stall_upload: bool,
}

#[derive(Clone)]
struct FakeNet {
    user: i64,
    shared: Arc<Mutex<Shared>>,
}

impl FakeNet {
    fn pair() -> (Self, Self) {
        let shared = Arc::new(Mutex::new(Shared {
            next_id: 21,
            next_file: 200,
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
            let chat = tl::types::EncryptedChat {
                id,
                access_hash: 88,
                date: 1,
                admin_id,
                participant_id,
                g_a_or_b: g_a,
                key_fingerprint,
            }
            .into();
            let to_admin = tl::types::EncryptedChat {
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
            let n = s.send_calls;
            s.send_calls += 1;
            if s.fail_send_after.is_some_and(|limit| n >= limit) {
                return Err(RpcFailure::Transient);
            }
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
            let qts = s.send_calls as i32;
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
            let (stall, fail_now, file_id) = {
                let mut s = shared.lock().unwrap();
                let idx = s.upload_calls;
                s.upload_calls += 1;
                let fid = s.next_file;
                s.next_file += 1;
                (s.stall_upload, s.fail_upload_index == Some(idx), fid)
            };
            if stall {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return Err(Error::Transport);
            }
            if fail_now {
                tokio::time::sleep(Duration::from_millis(20)).await;
                return Err(Error::Transport);
            }
            let size = source.size;
            let mut plain = Vec::new();
            std::io::Read::read_to_end(source.reader(), &mut plain).map_err(|_| Error::Media)?;
            let mut cipher = Vec::new();
            encrypt_file(&mut Cursor::new(&plain), &mut cipher, size, key)?;
            let mut s = shared.lock().unwrap();
            s.files.insert(file_id, cipher);
            s.fingerprints.insert(file_id, key.fingerprint());
            Ok(tl::types::InputEncryptedFileUploaded {
                id: file_id,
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
            let (fail, cipher) = {
                let s = shared.lock().unwrap();
                (
                    s.fail_download_file_id == Some(reference.file_id),
                    s.files.get(&reference.file_id).cloned(),
                )
            };
            if fail {
                return Err(Error::Transport);
            }
            let cipher = cipher.ok_or(Error::Media)?;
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

async fn pump_both(
    a: &SecretChatManager<PolicyStorage, FakeNet>,
    b: &SecretChatManager<MemoryStorage, FakeNet>,
    shared: &Arc<Mutex<Shared>>,
) {
    loop {
        let next = shared
            .lock()
            .unwrap()
            .updates
            .get_mut(&2002)
            .and_then(VecDeque::pop_front);
        let Some(u) = next else { break };
        b.handle_update(&u).await;
    }
    loop {
        let next = shared
            .lock()
            .unwrap()
            .updates
            .get_mut(&1001)
            .and_then(VecDeque::pop_front);
        let Some(u) = next else { break };
        a.handle_update(&u).await;
    }
}

async fn setup_pair(
    mode: StoreMode,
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
    let mut state = State::empty("11".repeat(32)).unwrap();
    state.mode = mode;
    inner.commit(&state).unwrap();
    let a = SecretChatManager::new(
        ta,
        PolicyStorage { inner, policy },
        "11".repeat(32),
        Options::default(),
    )
    .unwrap();
    let b = SecretChatManager::new(
        tb,
        MemoryStorage::default(),
        "22".repeat(32),
        Options::default(),
    )
    .unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let rx_sink = Arc::clone(&received);
    b.on("MessageReceived", "collect_audio", move |ev| {
        if let Event::MessageReceived(msg) = ev {
            rx_sink.lock().unwrap().push(*msg);
        }
        Ok(())
    })
    .unwrap();
    a.start().await.unwrap();
    b.start().await.unwrap();
    let id = a
        .create(
            tl::types::InputUser {
                user_id: 2002,
                access_hash: 0,
            }
            .into(),
        )
        .await
        .unwrap()
        .id;
    pump_both(&a, &b, &shared).await;
    b.accept(id).await.unwrap();
    pump_both(&a, &b, &shared).await;
    (a, b, shared, received, id)
}

#[tokio::test(start_paused = true)]
async fn batch_handles_protected_validation_abort_send_failure_and_audio_voice() {
    let (a, b, shared, received, id) = setup_pair(StoreMode::Protected, None).await;

    pump_both(&a, &b, &shared).await;
    let mut mp3 = vec![0xFF, 0xFB, 0x90, 0x00];
    mp3.resize(128_000 / 8 * 2, 0);
    let frame_len = 144usize * 128_000 / 44_100;
    mp3[frame_len..frame_len + 4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    let ids = a
        .send_files_batch(
            id,
            vec![
                BatchFileItem {
                    source: FileSource::bytes(mp3, "song.mp3").unwrap(),
                    options: SendFileOptions {
                        kind: Some(MediaKind::Audio),
                        ..Default::default()
                    },
                },
                BatchFileItem {
                    source: FileSource::bytes(vec![1u8; 64], "voice.ogg").unwrap(),
                    options: SendFileOptions {
                        kind: Some(MediaKind::VoiceNote),
                        ..Default::default()
                    },
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(ids.len(), 2);
    pump_both(&a, &b, &shared).await;
    let mut seen_audio = false;
    let mut seen_voice = false;
    let got = received.lock().unwrap().clone();
    assert_eq!(got.len(), 2, "expected 2 received messages on peer b");
    for m in &got {
        if let Some(enums::DecryptedMessageMedia::Document(doc)) = &m.media {
            for attr in &doc.attributes {
                if let enums::DocumentAttribute::Audio(audio) = attr {
                    if audio.voice {
                        seen_voice = true;
                    } else {
                        seen_audio = true;
                    }
                }
            }
        }
    }
    assert!(
        seen_audio && seen_voice,
        "seen_audio={seen_audio}, seen_voice={seen_voice}, got={got:?}"
    );

    // Phase 1 validation rejection fails before uploads.
    let before_uploads = shared.lock().unwrap().upload_calls;
    let err = a
        .send_files_batch(
            id,
            vec![BatchFileItem {
                source: FileSource::Path {
                    path: PathBuf::from("nonexistent-batch-file.bin"),
                    name: None,
                },
                options: SendFileOptions::default(),
            }],
        )
        .await
        .unwrap_err();
    assert_eq!(err, Error::Media);
    assert_eq!(shared.lock().unwrap().upload_calls, before_uploads);

    // save_files_concurrent aborts cleanly when one item fails.
    let dir = tempfile::tempdir().unwrap();
    let key = FileKey::generate().unwrap();
    let mut cipher = Vec::new();
    encrypt_file(&mut Cursor::new(b"good"), &mut cipher, 4, &key).unwrap();
    {
        let mut s = shared.lock().unwrap();
        s.files.insert(501, cipher.clone());
        s.files.insert(502, cipher);
        s.fail_download_file_id = Some(502);
    }
    let make_ref = |fid: i64| {
        let media = types::DecryptedMessageMediaDocument {
            thumb: Vec::new(),
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: 4,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: Vec::new(),
            caption: String::new(),
        }
        .into();
        MediaReference::new(
            id,
            &tl::types::EncryptedFile {
                id: fid,
                access_hash: 1,
                size: 4,
                dc_id: 2,
                key_fingerprint: key.fingerprint(),
            },
            &media,
        )
        .unwrap()
    };
    let err = a
        .save_files_concurrent(vec![
            (make_ref(501), dir.path().join("one.bin")),
            (make_ref(502), dir.path().join("two.bin")),
        ])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport | Error::Paused));

    // Phase 2 mid-batch upload failure aborts cleanly.
    shared.lock().unwrap().upload_calls = 0;
    shared.lock().unwrap().fail_upload_index = Some(1);
    let err = a
        .send_files_batch(
            id,
            vec![
                BatchFileItem {
                    source: FileSource::bytes(b"ok".to_vec(), "a.bin").unwrap(),
                    options: SendFileOptions::default(),
                },
                BatchFileItem {
                    source: FileSource::bytes(b"fail".to_vec(), "b.bin").unwrap(),
                    options: SendFileOptions::default(),
                },
            ],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport | Error::Paused));
    shared.lock().unwrap().fail_upload_index = None;

    // Phase 3 send failure after upload terminates the Protected chat with Error::Paused.
    let (a2, b2, shared2, _rx2, id2) = setup_pair(StoreMode::Protected, None).await;
    shared2.lock().unwrap().send_calls = 0;
    shared2.lock().unwrap().fail_send_after = Some(0);
    let err = a2
        .send_files_batch(
            id2,
            vec![BatchFileItem {
                source: FileSource::bytes(b"send-fail".to_vec(), "c.bin").unwrap(),
                options: SendFileOptions::default(),
            }],
        )
        .await
        .unwrap_err();
    assert_eq!(err, Error::Paused);
    shared2.lock().unwrap().fail_send_after = None;
    a2.stop().await.unwrap();
    b2.stop().await.unwrap();
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn batch_stall_watchdog_triggers_timeout() {
    let policy = RuntimePolicy {
        operation_seconds: 0.25,
        cleanup_seconds: 2.0,
        tasks: 4,
        bytes: 64 * 1024 * 1024,
        chats: 16,
        records: 1024,
        frame_bytes: 1024 * 1024,
    };
    let (a, b, shared, _received, id) = setup_pair(StoreMode::Bounded, Some(policy)).await;
    shared.lock().unwrap().stall_upload = true;
    let err = a
        .send_files_batch(
            id,
            vec![BatchFileItem {
                source: FileSource::bytes(b"stall".to_vec(), "s.bin").unwrap(),
                options: SendFileOptions::default(),
            }],
        )
        .await
        .unwrap_err();
    assert_eq!(err, Error::Transport);
    a.stop().await.unwrap();
    b.stop().await.unwrap();
}
