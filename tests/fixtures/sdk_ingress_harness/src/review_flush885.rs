//! Executor and completion controls with one deliberately occupied blocking worker.
use numera_grammers_secret_chat::{
    files::{FileKey, encrypt_file},
    grammers_client::Client,
    grammers_mtsender::SenderPool,
    grammers_session::{SessionData, storages::MemorySession},
    grammers_tl_types::{self as tl, Identifiable, Serializable},
    manager::Transport,
    media::MediaReference,
    transport::GrammersTransport,
    types,
};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use tokio::sync::Notify;
const LIMIT: Duration = Duration::from_secs(5);

async fn occupy_blocking_worker() -> (mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (unlock, locked) = mpsc::channel();
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let worker = tokio::task::spawn_blocking(move || {
        entered.send(()).unwrap();
        locked.recv_timeout(LIMIT).unwrap();
    });
    tokio::time::timeout(LIMIT, waiting).await.unwrap().unwrap();
    (unlock, worker)
}

pub fn run() {
    std::thread::spawn(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap()
            .block_on(async {
                let mut data = SessionData { home_dc: 2, ..Default::default() };
                data.dc_options.get_mut(&2).unwrap().auth_key = Some([7; 256]);
                let pool = SenderPool::new(Arc::new(MemorySession::from(data)), 123);
                let client = Client::new(pool.handle.clone());
                let key = FileKey::new(&[4; 32], &[8; 32]).unwrap();
                let plaintext = vec![42; 2 * 1024 * 1024];
                let mut encrypted = Vec::new();
                encrypt_file(&mut plaintext.as_slice(), &mut encrypted, plaintext.len() as u64, &key).unwrap();
                let ciphertext = Arc::new(encrypted);
                let first = Arc::new(Notify::new());
                let release = Arc::new(Notify::new());
                let plain_reply = Arc::new(Notify::new());
                let ram_reply = Arc::new(Notify::new());
                let initial = first.clone();
                let resume = release.clone();
                let file_reply = plain_reply.clone();
                let final_chunk = ram_reply.clone();
                let runner = tokio::spawn(pool.runner.run_offline_fixture(move |_, body| {
                    let (initial, resume, file_reply, final_chunk, ciphertext) = (initial.clone(), resume.clone(), file_reply.clone(), final_chunk.clone(), ciphertext.clone());
                    async move {
                        assert_eq!(u32::from_le_bytes(body[..4].try_into().unwrap()), tl::functions::upload::GetFile::CONSTRUCTOR_ID);
                        let request = super::super::decode::<tl::functions::upload::GetFile>(&body[4..]);
                        let is_plain = matches!(&request.location, tl::enums::InputFileLocation::InputDocumentFileLocation(location) if location.id == 1);
                        let bytes = if is_plain {
                            initial.notify_one();
                            resume.notified().await;
                            file_reply.notify_one();
                            vec![7]
                        } else {
                            let from = request.offset as usize;
                            let to = (from + request.limit as usize).min(ciphertext.len());
                            if to == ciphertext.len() { final_chunk.notify_one(); }
                            ciphertext[from..to].to_vec()
                        };
                        Ok(tl::enums::upload::File::File(tl::types::upload::File { r#type: tl::enums::storage::FileType::FileUnknown, mtime: 0, bytes }).to_bytes())
                    }
                }));
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("flushed.bin");
                let mut plain = std::pin::pin!(client.download_media(&Plain, &path));
                tokio::select! {
                    result = &mut plain => panic!("download completed before its reply: {result:?}"),
                    result = tokio::time::timeout(LIMIT, first.notified()) => result.unwrap(),
                }
                let (unlock, worker) = occupy_blocking_worker().await;
                release.notify_one();
                tokio::time::timeout(LIMIT, plain_reply.notified()).await.unwrap();
                assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(plain.as_mut().poll(cx).is_pending())).await, "file download returned before queued writes flushed");
                unlock.send(()).unwrap();
                worker.await.unwrap();
                tokio::time::timeout(LIMIT, plain).await.unwrap().unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), [7]);

                let reference = MediaReference::new(7, &tl::types::EncryptedFile { id: 2, access_hash: 88, size: plaintext.len() as i64, dc_id: 2, key_fingerprint: key.fingerprint() }, &types::DecryptedMessageMediaDocument { thumb: vec![], thumb_w: 0, thumb_h: 0, mime_type: "application/octet-stream".into(), size: plaintext.len() as i64, key: key.key().to_vec(), iv: key.iv().to_vec(), attributes: vec![], caption: String::new() }.into()).unwrap();
                let (unlock, worker) = occupy_blocking_worker().await;
                let native = GrammersTransport::new(client.clone());
                let mut ram = std::pin::pin!(native.download_bytes(&reference, plaintext.len()));
                tokio::select! {
                    _ = &mut ram => panic!("RAM download completed before the final reply"),
                    result = tokio::time::timeout(LIMIT, ram_reply.notified()) => result.unwrap(),
                }
                assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(ram.as_mut().poll(cx).is_pending())).await, "RAM download returned before its blocking decryption worker finished");
                unlock.send(()).unwrap();
                worker.await.unwrap();
                let bytes = tokio::time::timeout(LIMIT, ram).await.unwrap().unwrap();
                assert_eq!(bytes, plaintext);
                pool.handle.quit();
                tokio::time::timeout(LIMIT, runner).await.unwrap().unwrap();
                drop(pool.updates);
            });
    }).join().unwrap();
}

struct Plain;
impl numera_grammers_secret_chat::grammers_client::media::Downloadable for Plain {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(
            tl::types::InputDocumentFileLocation {
                id: 1,
                access_hash: 88,
                file_reference: vec![],
                thumb_size: String::new(),
            }
            .into(),
        )
    }
    fn size(&self) -> Option<usize> {
        Some(1)
    }
    fn dc_id(&self) -> Option<i32> {
        Some(2)
    }
}
