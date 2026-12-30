//! Shared test transport helpers for `rust_native_v0911`.
#![allow(clippy::unwrap_used, dead_code)]
use super::support::*;
use numera_grammers_secret_chat::{
    dh::DhConfig,
    error::Error,
    files::FileKey,
    manager::{Event, MessageReceived, RpcFailure, Sent, Transport, transport::BoxFuture},
    media::{MediaReference, SourceReader},
    protocol::SendEffect,
    types,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub fn collect(manager: &Manager) -> Arc<Mutex<Vec<MessageReceived>>> {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    manager
        .on("MessageReceived", "collect_v0911", move |event| {
            if let Event::MessageReceived(message) = event {
                sink.lock().unwrap().push(*message);
            }
            Ok(())
        })
        .unwrap();
    records
}

pub fn ogg_page(serial: u32, seq: u32, flags: u8, granule: u64, packets: &[&[u8]]) -> Vec<u8> {
    let mut lacing = Vec::new();
    let mut body = Vec::new();
    for pkt in packets {
        let mut remaining = pkt.len();
        while remaining >= 255 {
            lacing.push(255u8);
            remaining -= 255;
        }
        lacing.push(remaining as u8);
        body.extend_from_slice(pkt);
    }
    let mut page = Vec::with_capacity(27 + lacing.len() + body.len());
    page.extend_from_slice(b"OggS");
    page.push(0);
    page.push(flags);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&seq.to_le_bytes());
    page.extend_from_slice(&0u32.to_le_bytes());
    page.push(lacing.len() as u8);
    page.extend_from_slice(&lacing);
    page.extend_from_slice(&body);
    page
}

pub fn synthetic_opus(duration_secs: u64, pre_skip: u16) -> Vec<u8> {
    let mut head = Vec::from(b"OpusHead".as_slice());
    head.push(1);
    head.push(1);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);

    let mut tags = Vec::from(b"OpusTags".as_slice());
    let vendor = b"numera";
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes());

    let mut out = ogg_page(77, 0, 0x02, 0, &[&head]);
    out.extend_from_slice(&ogg_page(77, 1, 0x00, 0, &[&tags]));
    let p1 = vec![0xA1u8; 40];
    let p2 = vec![0xB2u8; 120];
    let p3 = vec![0xC3u8; 80];
    let end_granule = u64::from(pre_skip) + duration_secs * 48_000;
    out.extend_from_slice(&ogg_page(77, 2, 0x04, end_granule, &[&p1, &p2, &p3]));
    out
}

#[derive(Clone)]
pub struct SlowUploadTransport {
    pub inner: Fake,
    pub delay: Duration,
}

impl Transport for SlowUploadTransport {
    fn dh_config(&self) -> BoxFuture<'_, Result<DhConfig, Error>> {
        self.inner.dh_config()
    }
    fn request(
        &self,
        peer: grammers_tl_types::enums::InputUser,
        random_id: i32,
        g_a: Vec<u8>,
    ) -> BoxFuture<'_, std::result::Result<grammers_tl_types::enums::EncryptedChat, RpcFailure>>
    {
        self.inner.request(peer, random_id, g_a)
    }
    fn accept(
        &self,
        id: i32,
        access_hash: i64,
        g_b: Vec<u8>,
        fingerprint: i64,
    ) -> BoxFuture<'_, std::result::Result<grammers_tl_types::enums::EncryptedChat, RpcFailure>>
    {
        self.inner.accept(id, access_hash, g_b, fingerprint)
    }
    fn discard(&self, id: i32, delete_history: bool) -> BoxFuture<'_, Result<(), Error>> {
        self.inner.discard(id, delete_history)
    }
    fn send<'a>(
        &'a self,
        effect: &'a SendEffect,
    ) -> BoxFuture<'a, std::result::Result<Sent, RpcFailure>> {
        self.inner.send(effect)
    }
    fn upload<'a>(
        &'a self,
        _source: &'a mut SourceReader,
        _key: &'a FileKey,
    ) -> BoxFuture<'a, Result<grammers_tl_types::enums::InputEncryptedFile, Error>> {
        let delay = self.delay;
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Err(Error::Transport)
        })
    }
    fn download_bytes<'a>(
        &'a self,
        reference: &'a MediaReference,
        maximum: usize,
    ) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        self.inner.download_bytes(reference, maximum)
    }
    fn download<'a>(
        &'a self,
        reference: &'a MediaReference,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<PathBuf, Error>> {
        self.inner.download(reference, path)
    }
    fn download_external_document<'a>(
        &'a self,
        document: &'a types::DecryptedMessageMediaExternalDocument,
        maximum: usize,
    ) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        self.inner.download_external_document(document, maximum)
    }
}
