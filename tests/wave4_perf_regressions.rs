#![allow(deprecated)]
#![allow(clippy::unwrap_used)]
//! Regression tests for Wave 4 performance optimizations (Plans 088-092).

use numera_grammers_secret_chat::autosave::AutoSave;
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::files::PathAllocator;
#[cfg(feature = "desktop-export")]
use numera_grammers_secret_chat::export::output_file::OutputFile;
use numera_grammers_secret_chat::files::{FileKey, encrypt_file, save_file};
use numera_grammers_secret_chat::ogg::{sniff_voice_metadata, sniff_voice_metadata_reader};
use numera_grammers_secret_chat::storage_backend::PersistedOutboxEntry;
use serde_json::json;
use std::fs;
use std::io::{Cursor, Seek};

#[cfg(feature = "desktop-export")]
#[test]
fn path_allocator_handles_500_collisions_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("photo.jpg"), b"seed").unwrap();
    let mut allocator = PathAllocator::new();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..500 {
        let rel = allocator.prepare(dir.path(), "photo.jpg");
        assert!(seen.insert(rel.clone()), "duplicate allocated path: {rel}");
        fs::write(dir.path().join(&rel), b"x").unwrap();
    }
    assert_eq!(seen.len(), 500);
    assert!(!seen.contains("photo.jpg"));
}

#[cfg(feature = "desktop-export")]
#[test]
fn output_file_bufwriter_flushes_on_close_and_keeps_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.html");
    let mut out = OutputFile::new(&path);
    let payload = vec![b'a'; 100 * 1024];
    out.write_block(&payload[..1024]).unwrap();
    out.write_block(&payload[1024..]).unwrap();
    assert_eq!(out.size(), payload.len() as u64);
    out.close();
    assert_eq!(fs::read(&path).unwrap(), payload);
}

#[test]
fn streaming_decrypt_saver_coalesces_large_roundtrip() {
    let key = FileKey::new(&[0x11; 32], &[0x22; 32]).unwrap();
    let plain: Vec<u8> = (0..(1024 * 1024 + 37)).map(|i| (i % 251) as u8).collect();
    let mut cipher = Vec::new();
    encrypt_file(
        &mut Cursor::new(&plain),
        &mut cipher,
        plain.len() as u64,
        &key,
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let out_path = dir.path().join("roundtrip.bin");
    save_file(
        &mut Cursor::new(&cipher),
        &out_path,
        plain.len() as u64,
        &key,
        key.fingerprint(),
    )
    .unwrap();
    assert_eq!(fs::read(&out_path).unwrap(), plain);
}

#[test]
fn storage_backend_outbox_payload_accepts_base64_and_legacy_array() {
    let entry = PersistedOutboxEntry {
        random_id: 99,
        out_seq_no: 4,
        payload: vec![0, 1, 2, 250, 255],
        attempts: 2,
    };
    let encoded = serde_json::to_value(&entry).unwrap();
    assert!(
        encoded["payload"].is_string(),
        "new outbox payload must serialize as base64 string"
    );
    let roundtrip: PersistedOutboxEntry = serde_json::from_value(encoded).unwrap();
    assert_eq!(roundtrip, entry);

    let legacy = json!({
        "random_id": 99,
        "out_seq_no": 4,
        "payload": [0, 1, 2, 250, 255],
        "attempts": 2
    });
    let from_legacy: PersistedOutboxEntry = serde_json::from_value(legacy).unwrap();
    assert_eq!(from_legacy, entry);
}

#[test]
fn encrypted_autosave_v2_appends_reads_and_rejects_tamper() {
    let dir = tempfile::tempdir().unwrap();
    let store = AutoSave::open_encrypted(dir.path(), [0x42; 32], "owner-v2".into()).unwrap();
    for i in 0..8 {
        store
            .append(7, &json!({"id": i, "text": format!("msg-{i}")}))
            .unwrap();
    }
    let log_path = dir.path().join("7").join("messages.enc");
    let raw = fs::read(&log_path).unwrap();
    assert!(raw.starts_with(b"KSC-AUTO-LOG-V2\0"));
    assert_eq!(store.read(7).unwrap().len(), 8);

    // Flipping a byte inside the ciphertext must fail authentication.
    let mut tampered = raw.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x55;
    fs::write(&log_path, &tampered).unwrap();
    assert!(store.read(7).is_err());

    // Delete must invalidate any cached tail so recreating the chat starts clean.
    fs::write(&log_path, &raw).unwrap();
    store.delete(7).unwrap();
    store
        .append(7, &json!({"id": 100, "text": "fresh"}))
        .unwrap();
    let after_delete = store.read(7).unwrap();
    assert_eq!(after_delete.len(), 1);
    assert_eq!(after_delete[0]["id"], json!(100));
}

#[test]
fn ogg_streaming_reader_matches_slice_metadata() {
    let ogg_page = |serial: [u8; 4], flags: u8, granule: u64, payload: &[u8]| -> Vec<u8> {
        let mut out = Vec::with_capacity(28 + payload.len());
        out.extend_from_slice(b"OggS");
        out.push(0);
        out.push(flags);
        out.extend_from_slice(&granule.to_le_bytes());
        out.extend_from_slice(&serial);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let segs: Vec<u8> = {
            let mut rem = payload.len();
            let mut v = Vec::new();
            while rem >= 255 {
                v.push(255);
                rem -= 255;
            }
            v.push(rem as u8);
            v
        };
        out.push(segs.len() as u8);
        out.extend_from_slice(&segs);
        out.extend_from_slice(payload);
        out
    };
    let serial = [1, 2, 3, 4];
    let mut head = b"OpusHead".to_vec();
    head.extend_from_slice(&[1, 1, 0, 0]);
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    let mut data = Vec::new();
    data.extend_from_slice(&ogg_page(serial, 2, 0, &head));
    data.extend_from_slice(&ogg_page(serial, 0, 0, b"OpusTags"));
    for i in 1..=20u64 {
        data.extend_from_slice(&ogg_page(serial, 0, i * 48_000, &[0xAA; 40]));
    }
    let slice_meta = sniff_voice_metadata(&data).unwrap();
    let mut cursor = Cursor::new(&data);
    let stream_meta = sniff_voice_metadata_reader(&mut cursor, data.len() as u64).unwrap();
    assert_eq!(stream_meta, slice_meta);
    assert_eq!(cursor.stream_position().unwrap(), 0);
}
