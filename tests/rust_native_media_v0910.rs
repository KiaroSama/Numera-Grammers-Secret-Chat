#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;
use numera_grammers_secret_chat::{
    enums,
    error::Error,
    manager::{Event, MessageReceived, Options, SecretChatManager, SendFileOptions},
    media::{self, FileSource, MediaKind},
    storage::{MemoryStorage, State, Storage, StoreMode},
    types,
};
use std::sync::{Arc, Mutex};
use support::*;

fn png_header(w: u32, h: u32) -> Vec<u8> {
    let mut bytes = Vec::from(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".as_slice());
    bytes.extend_from_slice(&w.to_be_bytes());
    bytes.extend_from_slice(&h.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

fn jpeg_header(w: u16, h: u16) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
    bytes.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
    bytes.extend_from_slice(&h.to_be_bytes());
    bytes.extend_from_slice(&w.to_be_bytes());
    bytes.extend_from_slice(&[0x03, 0x01, 0x11, 0x00]);
    bytes
}

fn webp_vp8x_header(w: u32, h: u32) -> Vec<u8> {
    let mut bytes =
        Vec::from(b"RIFF\x20\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x00\x00\x00\x00".as_slice());
    let wm1 = (w - 1).to_le_bytes();
    let hm1 = (h - 1).to_le_bytes();
    bytes.extend_from_slice(&wm1[..3]);
    bytes.extend_from_slice(&hm1[..3]);
    bytes
}

fn sample_external_sticker(id: i64, size: i32) -> types::DecryptedMessageMediaExternalDocument {
    types::DecryptedMessageMediaExternalDocument {
        id,
        access_hash: 999_888_777,
        date: 1_700_000_000,
        mime_type: "image/webp".into(),
        size,
        thumb: enums::PhotoSize::Empty(types::PhotoSizeEmpty { r#type: "t".into() }),
        dc_id: 2,
        attributes: vec![
            types::DocumentAttributeSticker {
                alt: "🍿".into(),
                stickerset: enums::InputStickerSet::Empty,
            }
            .into(),
            types::DocumentAttributeImageSize { w: 512, h: 512 }.into(),
        ],
    }
}

fn collect(manager: &Manager) -> Arc<Mutex<Vec<MessageReceived>>> {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    manager
        .on("MessageReceived", "collect_v0910", move |event| {
            if let Event::MessageReceived(message) = event {
                sink.lock().unwrap().push(*message);
            }
            Ok(())
        })
        .unwrap();
    records
}

#[test]
fn sniff_image_dimensions_parses_png_jpeg_and_webp() {
    assert_eq!(
        media::sniff_image_dimensions(&png_header(1920, 1080)),
        Some((1920, 1080))
    );
    assert_eq!(
        media::sniff_image_dimensions(&jpeg_header(1280, 720)),
        Some((1280, 720))
    );
    assert_eq!(
        media::sniff_image_dimensions(&webp_vp8x_header(512, 384)),
        Some((512, 384))
    );
    assert_eq!(media::sniff_image_dimensions(b"not an image"), None);
    assert_eq!(media::sniff_image_dimensions(&png_header(0, 100)), None);
}

#[tokio::test]
async fn photo_send_sniffs_png_dimensions_and_forwards_as_photo() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let got_a = collect(&a);
    let payload = png_header(640, 480);
    a.send_file(
        id,
        FileSource::bytes(payload.clone(), "shot.png").unwrap(),
        SendFileOptions {
            kind: Some(MediaKind::Photo),
            caption: "hi photo".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let received = got_b.lock().unwrap()[0].clone();
    match received.media.as_ref() {
        Some(enums::DecryptedMessageMedia::Photo(photo)) => {
            assert_eq!((photo.w, photo.h), (640, 480));
            assert_eq!(photo.size, payload.len() as i32);
            assert_eq!(photo.caption, "hi photo");
        }
        _ => panic!("expected DecryptedMessageMedia::Photo"),
    }
    b.forward_message_file(id, &received, "re-captioned", None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    let forwarded = got_a.lock().unwrap()[0].clone();
    assert!(matches!(
        forwarded.media.as_ref(),
        Some(enums::DecryptedMessageMedia::Photo(p)) if p.w == 640 && p.h == 480 && p.caption == "re-captioned"
    ));
}

#[tokio::test]
async fn external_document_roundtrips_without_upload_and_downloads_bounded() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let bytes = b"RIFF....WEBPfake-sticker".to_vec();
    let sticker = sample_external_sticker(5767403628348313292, bytes.len() as i32);
    world
        .lock()
        .unwrap()
        .files
        .insert(sticker.id, bytes.clone());
    let before_uploads = world.lock().unwrap().uploads;
    a.send_external_document(id, sticker.clone(), None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    assert_eq!(world.lock().unwrap().uploads, before_uploads);
    let received = got_b.lock().unwrap()[0].clone();
    let arrived = match received.media.as_ref() {
        Some(enums::DecryptedMessageMedia::ExternalDocument(ext)) => ext.clone(),
        _ => panic!("expected ExternalDocument"),
    };
    assert_eq!(arrived.id, sticker.id);
    assert_eq!(arrived.access_hash, sticker.access_hash);
    assert_eq!(arrived.dc_id, sticker.dc_id);
    assert_eq!(
        b.receive_external_document(id, &arrived, bytes.len() - 1)
            .await
            .unwrap_err(),
        Error::Capacity
    );
    assert_eq!(
        b.receive_external_document(id, &arrived, bytes.len())
            .await
            .unwrap(),
        bytes
    );
    let dir = tempfile::tempdir().unwrap();
    let saved = b
        .save_external_document(id, &arrived, &dir.path().join("sticker.webp"), bytes.len())
        .await
        .unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), bytes);
}

#[tokio::test]
async fn external_document_rejects_invalid_and_protected_save() {
    let (a, _b, _w, id) = established().await;
    let mut bad = sample_external_sticker(0, 10);
    assert_eq!(
        a.send_external_document(id, bad.clone(), None)
            .await
            .unwrap_err(),
        Error::Media
    );
    bad.id = 42;
    bad.dc_id = 0;
    assert_eq!(
        a.receive_external_document(id, &bad, 100)
            .await
            .unwrap_err(),
        Error::Media
    );
    bad.dc_id = 2;
    let (fake_a, _) = Fake::pair();
    let mut state = State::empty("33".repeat(32)).unwrap();
    state.mode = StoreMode::Protected;
    let mut storage = MemoryStorage::default();
    storage.commit(&state).unwrap();
    let manager =
        SecretChatManager::new(fake_a, storage, "33".repeat(32), Options::default()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        manager
            .save_external_document(id, &bad, &dir.path().join("blocked.webp"), 100)
            .await
            .unwrap_err(),
        Error::Paused
    );
}
