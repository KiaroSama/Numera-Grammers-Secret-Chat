use super::server::Server;
use numera_grammers_secret_chat::{
    files::{FileKey, decrypt_file, encrypt_file},
    grammers_tl_types::{self as tl, Identifiable},
    manager::Transport,
    media::{FileSource, MediaReference},
    transport::GrammersTransport,
    types,
};
use std::sync::{Arc, Mutex};
pub async fn run(transport: &GrammersTransport, model: &Arc<Mutex<Server>>) {
    let key = FileKey::new(&[1; 32], &[2; 32]).unwrap();
    for size in [65, 11 * 1024 * 1024] {
        let plaintext = vec![0xa7; size];
        let mut input = FileSource::bytes(plaintext.clone(), "native-fixture.bin")
            .unwrap()
            .open()
            .unwrap();
        let file = Transport::upload(transport, &mut input, &key)
            .await
            .unwrap();
        let (id, parts, checksum) = match file {
            tl::enums::InputEncryptedFile::Uploaded(f) => {
                assert_eq!(size, 65);
                assert_eq!(f.key_fingerprint, key.fingerprint());
                (f.id, f.parts, Some(f.md5_checksum))
            }
            tl::enums::InputEncryptedFile::BigUploaded(f) => {
                assert!(size > 10 * 1024 * 1024);
                assert_eq!(f.key_fingerprint, key.fingerprint());
                (f.id, f.parts, None)
            }
            _ => unreachable!(),
        };
        let bytes = model.lock().unwrap().files[&id].clone();
        assert_eq!(parts as usize, bytes.len().div_ceil(512 * 1024));
        assert_eq!(bytes.len(), size.div_ceil(16) * 16);
        if let Some(checksum) = checksum {
            let expected = numera_grammers_secret_chat::media::md5_digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(checksum, expected);
        }
        let mut decoded = Vec::new();
        decrypt_file(&mut &bytes[..], &mut decoded, size as u64, &key).unwrap();
        assert_eq!(decoded, plaintext);
    }
    let plaintext = vec![0x5a; 65];
    let mut encrypted = Vec::new();
    encrypt_file(&mut &plaintext[..], &mut encrypted, 65, &key).unwrap();
    model.lock().unwrap().download = encrypted.clone();
    let reference = MediaReference::new(
        7,
        &tl::types::EncryptedFile {
            id: 9,
            access_hash: 99,
            size: 80,
            dc_id: 4,
            key_fingerprint: key.fingerprint(),
        },
        &types::DecryptedMessageMediaDocument {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: 65,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: vec![],
            caption: String::new(),
        }
        .into(),
    )
    .unwrap();
    let before = model.lock().unwrap().calls.len();
    assert!(
        Transport::download_bytes(transport, &reference, 64)
            .await
            .is_err()
    );
    assert_eq!(model.lock().unwrap().calls.len(), before);
    assert_eq!(
        Transport::download_bytes(transport, &reference, 65)
            .await
            .unwrap(),
        plaintext
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/native.bin");
    Transport::download(transport, &reference, &path)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), plaintext);
    assert!(
        model
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(_, id)| *id == tl::functions::upload::GetFile::CONSTRUCTOR_ID)
            .all(|(dc, _)| *dc == 4)
    );
    for length in [16, 96] {
        model.lock().unwrap().download = vec![0; length];
        assert!(
            Transport::download_bytes(transport, &reference, 65)
                .await
                .is_err()
        );
    }
    model.lock().unwrap().download = encrypted;
    model.lock().unwrap().failure = Some("FILE_REFERENCE_EXPIRED");
    assert!(
        Transport::download_bytes(transport, &reference, 65)
            .await
            .is_err()
    );
    model.lock().unwrap().failure = Some("FILE_REFERENCE_EXPIRED");
    assert!(
        Transport::download(transport, &reference, &path)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), plaintext);

    // Multi-chunk (5 chunks = 2.5 MiB) download, zeroizing buffer, and 0-byte edge case.
    let multi_plain: Vec<u8> = (0..(5 * 512 * 1024)).map(|i| (i % 251) as u8).collect();
    let mut multi_cipher = Vec::new();
    encrypt_file(
        &mut &multi_plain[..],
        &mut multi_cipher,
        multi_plain.len() as u64,
        &key,
    )
    .unwrap();
    let multi_ref = MediaReference::new(
        7,
        &tl::types::EncryptedFile {
            id: 19,
            access_hash: 99,
            size: multi_cipher.len() as i64,
            dc_id: 4,
            key_fingerprint: key.fingerprint(),
        },
        &types::DecryptedMessageMediaDocument {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: multi_plain.len() as i64,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: vec![],
            caption: String::new(),
        }
        .into(),
    )
    .unwrap();
    model.lock().unwrap().download = multi_cipher.clone();
    let multi_path = dir.path().join("multi.bin");
    Transport::download(transport, &multi_ref, &multi_path)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&multi_path).unwrap(), multi_plain);
    let zeroized = Transport::download_bytes(transport, &multi_ref, multi_plain.len())
        .await
        .unwrap();
    assert_eq!(zeroized, multi_plain);

    // Mid-download short chunk and fatal RPC on chunk 2 fail cleanly without leaving temp files.
    model.lock().unwrap().short_get_file_offset = Some(512 * 1024);
    assert!(
        Transport::download(transport, &multi_ref, &dir.path().join("short.bin"))
            .await
            .is_err()
    );
    assert!(!dir.path().join("short.bin").exists());
    model.lock().unwrap().fail_get_file_offset = Some((2 * 512 * 1024, "FILE_ID_INVALID"));
    assert!(
        Transport::download(transport, &multi_ref, &dir.path().join("rpc-fail.bin"))
            .await
            .is_err()
    );
    assert!(!dir.path().join("rpc-fail.bin").exists());

    // 0-byte download edge case.
    let mut empty_cipher = Vec::new();
    encrypt_file(&mut &[][..], &mut empty_cipher, 0, &key).unwrap();
    let empty_ref = MediaReference::new(
        7,
        &tl::types::EncryptedFile {
            id: 20,
            access_hash: 99,
            size: empty_cipher.len() as i64,
            dc_id: 4,
            key_fingerprint: key.fingerprint(),
        },
        &types::DecryptedMessageMediaDocument {
            thumb: vec![],
            thumb_w: 0,
            thumb_h: 0,
            mime_type: "application/octet-stream".into(),
            size: 0,
            key: key.key().to_vec(),
            iv: key.iv().to_vec(),
            attributes: vec![],
            caption: String::new(),
        }
        .into(),
    )
    .unwrap();
    model.lock().unwrap().download = empty_cipher;
    assert!(
        Transport::download_bytes(transport, &empty_ref, 0)
            .await
            .unwrap()
            .is_empty()
    );

    // Happy-path external document download.
    let ext_bytes = b"sticker-payload-bytes".to_vec();
    model.lock().unwrap().download = ext_bytes.clone();
    let ext_doc = types::DecryptedMessageMediaExternalDocument {
        id: 55,
        access_hash: 77,
        date: 1,
        mime_type: "image/webp".into(),
        size: ext_bytes.len() as i32,
        thumb: numera_grammers_secret_chat::enums::PhotoSize::Empty(types::PhotoSizeEmpty {
            r#type: "t".into(),
        }),
        dc_id: 4,
        attributes: vec![],
    };
    assert_eq!(
        Transport::download_external_document(transport, &ext_doc, 1024)
            .await
            .unwrap(),
        ext_bytes
    );

    // Multi-chunk upload (5 chunks) with SaveFilePart returning Ok(false) exhaustion.
    model.lock().unwrap().reject_save_part = Some(2);
    let mut failing_input = FileSource::bytes(multi_plain, "reject.bin")
        .unwrap()
        .open()
        .unwrap();
    assert!(
        Transport::upload(transport, &mut failing_input, &key)
            .await
            .is_err()
    );
    model.lock().unwrap().reject_save_part = None;
}
