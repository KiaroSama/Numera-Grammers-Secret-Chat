#![forbid(unsafe_code)]

use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use numera_grammers_secret_chat::chat::{Chat, ChatState};
use numera_grammers_secret_chat::crypto::SharedKey;
use numera_grammers_secret_chat::error::Result as CrateResult;
use numera_grammers_secret_chat::protocol::Protocol;
use numera_grammers_secret_chat::storage::{EncryptedFileStorage, State, Storage};

const SCALES: [u32; 4] = [1, 16, 64, 128];
const STORE_KEY: [u8; 32] = [0x32; 32];
const CHAT_KEY: [u8; 256] = [0x42; 256];
const OWNER: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const CHAT_ID: i32 = 7;
const RUNTIME_CEILING: Duration = Duration::from_secs(120);

struct Sample {
    elapsed: Duration,
    serialized_bytes: u64,
}

struct MeasuredStore<'a> {
    store: EncryptedFileStorage,
    path: &'a std::path::Path,
    samples: &'a Mutex<Vec<Sample>>,
}

impl Storage for MeasuredStore<'_> {
    fn load(&self) -> CrateResult<Option<State>> {
        self.store.load()
    }

    fn commit(&mut self, state: &State) -> CrateResult<()> {
        let start = Instant::now();
        self.store.commit(state)?;
        let elapsed = start.elapsed();
        let disk_bytes = fs::metadata(self.path)
            .map_err(|_| numera_grammers_secret_chat::error::Error::Storage)?
            .len();
        self.samples
            .lock()
            .map_err(|_| numera_grammers_secret_chat::error::Error::Storage)?
            .push(Sample {
                elapsed,
                serialized_bytes: disk_bytes,
            });
        Ok(())
    }

    fn resume_storage(&mut self) -> CrateResult<Option<State>> {
        self.store.resume_storage()
    }
}

#[test]
fn measures_encrypted_checkpoint_and_receipt_serialization()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let benchmark_started = Instant::now();
    let scales: &[u32] = if std::env::var_os("NUMERA_BENCH_FULL").is_some() {
        &SCALES
    } else {
        &[1, 4]
    };
    let key = SharedKey::from_slice(&CHAT_KEY)?;
    for &messages in scales {
        let path = dir
            .path()
            .join(format!("checkpoint-workload-{messages}.enc"));
        let samples = Mutex::new(Vec::new());
        let store = MeasuredStore {
            store: EncryptedFileStorage::open(path.clone(), STORE_KEY)?,
            path: &path,
            samples: &samples,
        };
        let mut protocol = Protocol::open(store, OWNER.into())?;
        protocol.start()?;
        let mut chat = Chat::new(CHAT_ID, 101, 202, false, ChatState::Ready);
        chat.adopt_key(key.clone())?;
        protocol.insert_chat(chat)?;
        samples.lock().map_err(|_| "poisoned")?.clear();

        let started = Instant::now();
        for seq in 0..messages {
            assert!(
                benchmark_started.elapsed() < RUNTIME_CEILING,
                "checkpoint benchmark stalled"
            );
            protocol.mutate_chat(CHAT_ID, |c| {
                c.out_seq_no = i32::try_from(seq + 1)
                    .map_err(|_| numera_grammers_secret_chat::error::Error::InvalidState)?;
                Ok(())
            })?;
        }
        let elapsed = started.elapsed();
        drop(protocol);
        let samples = samples.into_inner()?;
        assert_eq!(samples.len(), messages as usize);
        let total_bytes: u64 = samples.iter().map(|s| s.serialized_bytes).sum();
        let total_commit: Duration = samples.iter().map(|s| s.elapsed).sum();
        let peak_bytes = samples
            .iter()
            .map(|s| s.serialized_bytes)
            .max()
            .unwrap_or(0);
        eprintln!(
            "messages={messages} checkpoints={} wall={elapsed:?} commit={total_commit:?} \
             avg_bytes={} peak_bytes={peak_bytes}",
            samples.len(),
            total_bytes / samples.len() as u64,
        );
    }
    assert!(
        benchmark_started.elapsed() < RUNTIME_CEILING,
        "checkpoint benchmark exceeded its runtime ceiling"
    );
    Ok(())
}
