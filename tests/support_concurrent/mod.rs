//! Shared test transport fixture for concurrent transfer suites.
#![allow(clippy::unwrap_used, dead_code)]
#![forbid(unsafe_code)]

use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    dh::DhConfig,
    error::{Error, Result},
    files::{FileKey, encrypt_file},
    manager::{
        Event, MessageReceived, Options, RpcFailure, SecretChatManager, Sent, Transport,
        transport::BoxFuture,
    },
    media::{MediaReference, SourceReader},
    protocol::SendEffect,
    storage::{MemoryStorage, RuntimePolicy, State, Storage, StoreMode},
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
pub struct Shared {
    pub next_id: i32,
    pub next_file: i64,
    pub requests: BTreeMap<i32, (i64, i64, Vec<u8>)>,
    pub updates: BTreeMap<i64, VecDeque<tl::enums::Update>>,
    pub files: BTreeMap<i64, Vec<u8>>,
    pub fingerprints: BTreeMap<i64, i32>,
    pub sent_order: Vec<i64>,
    pub active_uploads: Arc<AtomicUsize>,
    pub max_active_uploads: Arc<AtomicUsize>,
    pub active_downloads: Arc<AtomicUsize>,
    pub max_active_downloads: Arc<AtomicUsize>,
    pub upload_delays_ms: VecDeque<u64>,
    pub download_delay_ms: u64,
    pub stalled_upload: bool,
    pub progress_upload_steps: usize,
    pub progress_step_ms: u64,
}

#[derive(Clone)]
pub struct FakeNet {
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

pub struct PolicyStorage {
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

pub async fn setup_pair(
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
