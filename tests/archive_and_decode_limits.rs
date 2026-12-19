#![allow(clippy::unwrap_used)]
mod support_protocol;

use std::fs;

use numera_grammers_secret_chat::{
    autosave::{AutoSave, AutoSaveStore, SavedMediaRecord, SavedSecretMessage},
    error::Error,
    export::{
        html_media::image_readable,
        qt_jpeg,
        thumbnail::{ThumbnailOptions, write_image_thumb},
    },
    export_archive::{ExportFormat, ExportMediaFilter, ExportOptions, export_saved_chat},
    media::SecretMediaKind,
    sequence::{self, MAX_GAP_BYTES},
};
use serde_json::json;

#[test]
fn autosave_store_v4_rejects_a_different_owner() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.bin");
    let key = [42; 32];
    let mut store = AutoSaveStore::open_bound(path.clone(), key, "owner-a".into()).unwrap();
    store.start_auto_save(7).unwrap();
    drop(store);
    let before = fs::read(&path).unwrap();
    assert!(before.starts_with(b"KIARO-AUTOSAVE-V2\0"));
    assert!(AutoSaveStore::open_bound(path.clone(), key, "owner-b".into()).is_err());
    assert!(AutoSaveStore::open(path.clone(), key).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    let store = AutoSaveStore::open_bound(path, key, "owner-a".into()).unwrap();
    assert!(store.is_auto_save_enabled(7));
}

#[cfg(unix)]
#[test]
fn autosave_store_v4_rejects_world_readable_file_before_decryption() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.bin");
    let key = [42; 32];
    let bytes = b"deliberately invalid ciphertext";
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    for result in [
        AutoSaveStore::open(path.clone(), key),
        AutoSaveStore::open_bound(path.clone(), key, "owner-a".into()),
    ] {
        assert!(
            matches!(result, Err(numera_grammers_secret_chat::errors::SecretChatError::StoreCorrupt { reason, .. }) if reason == "auto-save store requires private file permissions")
        );
    }
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn autosave_read_bounds_and_distinguishes_truncated_tails_from_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let (archive, _) = AutoSave::enabled(dir.path()).unwrap();
    archive
        .append(7, &json!({"id": 1, "text": "public fixture"}))
        .unwrap();
    let path = dir.path().join("7/messages.jsonl");
    fs::write(&path, b"{\"id\":1}\n{\"id\":").unwrap();
    assert_eq!(archive.read(7).unwrap(), [json!({"id": 1})]);
    for corrupt in [
        b"{\"id\":1}\nnot-json\n".as_slice(),
        b"{\"id\":1}\nnot-json",
    ] {
        fs::write(&path, corrupt).unwrap();
        assert!(matches!(archive.read(7), Err(Error::InvalidState)));
        if !corrupt.ends_with(b"\n") {
            assert!(matches!(
                archive.append(7, &json!({"id": 2})),
                Err(Error::InvalidState)
            ));
        }
        assert_eq!(fs::read(&path).unwrap(), corrupt);
    }
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(archive.read(7), Err(Error::Capacity)));
}

#[cfg(unix)]
#[test]
fn autosave_read_and_pending_reject_symlink_leaves() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let (archive, _) = AutoSave::enabled(dir.path()).unwrap();
    let chat = dir.path().join("7");
    fs::create_dir(&chat).unwrap();
    let target = dir.path().join("other.json");
    fs::write(&target, b"{}").unwrap();
    symlink(&target, chat.join("messages.jsonl")).unwrap();
    symlink(&target, chat.join("pending.json")).unwrap();
    assert!(matches!(archive.read(7), Err(Error::Storage)));
    assert!(matches!(archive.pending(7), Err(Error::Storage)));
    assert_eq!(fs::read(target).unwrap(), b"{}");
}

#[cfg(unix)]
#[test]
fn export_thumbnail_and_direct_file_reject_symlinks() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let jpeg = include_bytes!("fixtures/tdexport_thumbs/small.source.jpg");
    let target = outside.path().join("outside.jpg");
    fs::write(&target, jpeg).unwrap();
    let source = root.path().join("source.jpg");
    symlink(&target, &source).unwrap();
    symlink(outside.path(), root.path().join("outside")).unwrap();
    let thumbnail =
        |path| write_image_thumb(root.path(), path, |size| size, &ThumbnailOptions::default());
    assert!(thumbnail("source.jpg").0.is_empty());
    assert!(thumbnail("outside/outside.jpg").0.is_empty());
    assert!(
        numera_grammers_secret_chat::export::fetch_files::LazyFile::new(&source)
            .write(b"wrong target")
            .is_err()
    );
    fs::remove_file(&source).unwrap();
    fs::write(&source, jpeg).unwrap();
    symlink(&target, root.path().join("source_thumb.jpg")).unwrap();
    assert!(thumbnail("source.jpg").0.is_empty());
    assert_eq!(fs::read(&target).unwrap(), jpeg);
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
}

#[test]
fn sequence_rejects_gap_queue_exceeding_aggregate_byte_cap() {
    use numera_grammers_secret_chat::protocol::{MAX_ENCRYPTED_FRAME_LEN, MAX_PENDING_FRAME_BYTES};

    assert_eq!(MAX_GAP_BYTES, MAX_PENDING_FRAME_BYTES);
    let message = "a".repeat(MAX_ENCRYPTED_FRAME_LEN / 2);
    let envelope = |raw| {
        let mut wrapper = support_protocol::wrap(1, 2 * raw, 144);
        wrapper.message = support_protocol::message(raw, &message);
        support_protocol::from_wrapper(wrapper)
    };
    let mut chat = support_protocol::chat(true, 0);
    let mut queued = 0;
    for raw in 1..=100 {
        let next = envelope(raw);
        assert!(next.body.len() < MAX_ENCRYPTED_FRAME_LEN);
        if queued + next.body.len() > MAX_GAP_BYTES {
            assert!(matches!(
                sequence::accept(&mut chat, next),
                Err(Error::Sequence)
            ));
            assert_eq!(chat.gaps.len(), usize::try_from(raw - 1).unwrap());
            assert_eq!(chat.in_seq_no, 0);
            return;
        }
        queued += next.body.len();
        sequence::accept(&mut chat, next).unwrap();
    }
    panic!("fixture did not reach the gap budget");
}

#[test]
fn thumbnail_and_html_media_reject_png_over_the_pixel_budget() {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("over-limit.png");
    let (width, height) = (5000, 4801);
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(
            &vec![0; width * height],
            width as u32,
            height as u32,
            ExtendedColorType::L8,
        )
        .unwrap();
    fs::write(&path, &bytes).unwrap();
    assert!(!image_readable(&path));
    assert!(
        write_image_thumb(
            dir.path(),
            "over-limit.png",
            |_| (40, 40),
            &ThumbnailOptions::default()
        )
        .0
        .is_empty()
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

fn archive_options(dir: &std::path::Path) -> ExportOptions {
    ExportOptions {
        chat_id: 7,
        chat_title: "Public fixture".into(),
        peer_id: 9,
        format: ExportFormat::HtmlAndJson,
        output_dir: dir.join("export"),
        assets_dir: None,
        media_root: Some(dir.to_path_buf()),
        media_filter: ExportMediaFilter {
            photos: true,
            videos: false,
            voice_messages: false,
            video_messages: false,
            stickers: false,
            gifs: false,
            files: false,
            size_limit_bytes: 1024 * 1024,
        },
        date_from_unix: None,
        date_to_unix: None,
        messages_per_page: 10,
    }
}

#[test]
fn export_archive_preserves_multi_chunk_and_small_tail_icc_profile() {
    let dir = tempfile::tempdir().unwrap();
    let source = include_bytes!("fixtures/tdexport_icc/adobe-thumbnail.source.jpg");
    let profile = include_bytes!("fixtures/tdexport_icc/adobe-rgb.icc");
    let marker = source.windows(2).position(|m| m == [255, 226]).unwrap();
    let length = usize::from(u16::from_be_bytes([source[marker + 2], source[marker + 3]]));
    let mut jpeg = source[..marker].to_vec();
    let (head, tail) = profile.split_at(profile.len() - 32);
    for (index, data) in [(2, tail), (1, head)] {
        jpeg.extend([255, 226]);
        jpeg.extend(((data.len() + 16) as u16).to_be_bytes());
        jpeg.extend(b"ICC_PROFILE\0");
        jpeg.extend([index, 2]);
        jpeg.extend(data);
    }
    jpeg.extend(&source[marker + 2 + length..]);
    assert_eq!(qt_jpeg::source_metadata(&jpeg).1, profile);
    fs::write(dir.path().join("photo.jpg"), &jpeg).unwrap();
    let options = archive_options(dir.path());
    let timestamp = 1;
    let messages = [SavedSecretMessage {
        id: 1,
        chat_id: 7,
        sender_id: 9,
        sender_name: "Peer".into(),
        date_unix: timestamp,
        outgoing: false,
        text: String::new(),
        reply_to_msg_id: None,
        ttl_seconds: None,
        media: Some(SavedMediaRecord {
            kind: SecretMediaKind::Photo,
            mime_type: "image/jpeg".into(),
            file_name: "photo.jpg".into(),
            size_bytes: jpeg.len() as u64,
            local_rel_path: Some("photo.jpg".into()),
            width: Some(8),
            height: Some(8),
            duration_secs: None,
        }),
    }];
    let report = export_saved_chat(&messages, &options).unwrap();
    let result = fs::read(report.output_dir.join("photos/photo_1_thumb.jpg")).unwrap();
    assert_eq!(
        qt_jpeg::source_metadata(&result).1,
        include_bytes!("fixtures/tdexport_icc/srgb.icc")
    );
    assert_eq!(
        result,
        include_bytes!("fixtures/tdexport_icc/adobe-thumbnail.expected.jpg")
    );
    let page = fs::read_to_string(&report.html_pages[0]).unwrap();
    assert!(page.contains("datetime=\"1970-01-01T00:00:01+00:00\">00:00 UTC"));
    assert!(page.contains(">1 January 1970</h2>"));
    assert!(
        fs::read_to_string(report.json_path.unwrap())
            .unwrap()
            .contains("\"date\": \"1970-01-01T00:00:01\"")
    );
}

#[cfg(unix)]
#[test]
fn archive_publish_rejects_symlink_destination() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let options = archive_options(dir.path());
    symlink(target.path(), &options.output_dir).unwrap();
    assert!(export_saved_chat(&[], &options).is_err());
    assert!(
        fs::symlink_metadata(&options.output_dir)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_dir(target.path()).unwrap().count(), 0);
}
