#![allow(clippy::unwrap_used)]
#[path = "support_media/forward_review.rs"]
mod forward_review;
#[path = "support_manager/seeded.rs"]
mod seeded;
#[path = "support_manager/mod.rs"]
mod support;
mod support_media_contract;
use numera_grammers_secret_chat::{
    Serializable, enums,
    files::FileKey,
    manager::{BatchFileItem, Options, SendFileOptions},
    media::{self, FileSource, MediaKind, MediaReference, Metadata},
};
use serde_json::json;
use std::{
    future::Future,
    io::{Read, Seek, SeekFrom},
    sync::Arc,
    time::Duration,
};
use support::*;
use support_media_contract::{
    attributes, collected, damaged_reference, forward, jpeg, refused_metadata, sent, webp,
};
#[test]
fn package_names_all_eight_kinds() {
    assert_eq!(
        media::MEDIA_KINDS,
        [
            "photo",
            "video",
            "document",
            "audio",
            "animation",
            "sticker",
            "video_note",
            "voice_note"
        ]
    );
}
#[test]
fn two_kinds_are_captionless() {
    assert_eq!(media::CAPTIONLESS_KINDS, ["sticker", "video_note"]);
}
#[tokio::test]
async fn document_carries_only_filename() {
    let (_, _, _, _, m) = sent("report.txt", None, Metadata::default()).await;
    assert_eq!(attributes(&m).len(), 1);
    assert!(
        matches!(&attributes(&m)[0],enums::DocumentAttribute::Filename(n)if n.file_name=="report.txt")
    );
}
#[tokio::test]
async fn audio_has_audio_attribute() {
    let (_, _, _, _, m) = sent("song.mp3", None, Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::Audio(a)if !a.voice))
    );
}
#[tokio::test]
async fn voice_note_sets_voice_flag() {
    let (_, _, _, _, m) = sent("note.ogg", Some(MediaKind::VoiceNote), Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::Audio(a)if a.voice))
    );
}
#[tokio::test]
async fn video_has_video_attribute() {
    let (_, _, _, _, m) = sent("clip.mp4", None, Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::Video(a)if !a.round_message))
    );
}
#[tokio::test]
async fn video_note_sets_round_flag() {
    let (_, _, _, _, m) = sent("round.mp4", Some(MediaKind::VideoNote), Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::Video(a)if a.round_message))
    );
}
#[tokio::test]
async fn photo_has_image_size_attribute() {
    let (_, _, _, _, m) = sent("photo.jpg", None, Metadata::default()).await;
    assert!(matches!(
        m.media.as_ref(),
        Some(enums::DecryptedMessageMedia::Photo(p)) if p.w == 0 && p.h == 0 && p.size == 5000
    ));
}
#[tokio::test]
async fn animation_is_marked_animated() {
    let (_, _, _, _, m) = sent("loop.gif", None, Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a, enums::DocumentAttribute::Animated))
    );
}
#[tokio::test]
async fn sticker_has_sticker_attribute() {
    let (_, _, _, _, m) = sent("face.webp", Some(MediaKind::Sticker), Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a, enums::DocumentAttribute::Sticker(_)))
    );
}
#[tokio::test]
async fn explicit_document_overrides_inference() {
    let (_, _, _, _, m) = sent("song.mp3", Some(MediaKind::Document), Metadata::default()).await;
    assert_eq!(attributes(&m).len(), 1);
    assert!(matches!(
        attributes(&m)[0],
        enums::DocumentAttribute::Filename(_)
    ));
}
#[tokio::test]
async fn every_kind_keeps_filename() {
    let (a, b, world, id) = established().await;
    let got = collected(&b);
    for (name, kind, expects_filename) in [
        ("a.mp3", MediaKind::Audio, true),
        ("b.ogg", MediaKind::VoiceNote, false),
        ("c.mp4", MediaKind::Video, false),
        ("d.mp4", MediaKind::VideoNote, false),
        ("e.jpg", MediaKind::Photo, false),
        ("f.gif", MediaKind::Animation, true),
        ("g.webp", MediaKind::Sticker, false),
        ("h.bin", MediaKind::Document, true),
    ] {
        a.send_file(
            id,
            FileSource::bytes(vec![1; 32], name).unwrap(),
            SendFileOptions {
                kind: Some(kind),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        pump(&a, &b, &world).await;
        let received = got.lock().unwrap().last().unwrap().clone();
        if kind == MediaKind::Photo {
            assert!(matches!(
                received.media.as_ref(),
                Some(enums::DecryptedMessageMedia::Photo(_))
            ));
        } else {
            let has_filename = attributes(&received)
                .iter()
                .any(|a| matches!(a, enums::DocumentAttribute::Filename(n) if n.file_name == name));
            assert_eq!(has_filename, expects_filename, "kind={kind:?}");
        }
    }
}
#[tokio::test]
async fn impossible_kind_refused_before_upload() {
    let (a, b, world, id) = established().await;
    let error = a
        .send_file(
            id,
            FileSource::bytes(vec![1; 32], "song.mp3").unwrap(),
            SendFileOptions {
                kind: Some(MediaKind::Video),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("song.mp3"));
    assert!(error.to_string().contains("video"));
    assert_eq!(world.lock().unwrap().uploads, 0);
    a.stop().await.unwrap();
    b.stop().await.unwrap();
    photo_size_is_checked_before_upload().await;
}

const MAX_PHOTO_SIZE: u64 = (1u64 << 31) - 1;

/// A size-only fixture: no 2 GiB allocation or filesystem use.
struct VirtualMedia {
    size: u64,
    position: u64,
}
impl Read for VirtualMedia {
    fn read(&mut self, _output: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("virtual media has no readable payload"))
    }
}
impl Seek for VirtualMedia {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        match position {
            SeekFrom::Start(n) => self.position = n,
            SeekFrom::End(0) => self.position = self.size,
            SeekFrom::Current(0) => {}
            _ => return Err(std::io::Error::other("unexpected virtual media seek")),
        }
        Ok(self.position)
    }
}

fn oversized_item(kind: Option<MediaKind>, name: &str) -> BatchFileItem {
    BatchFileItem {
        source: FileSource::stream(
            Box::new(VirtualMedia {
                size: MAX_PHOTO_SIZE + 1,
                position: 0,
            }),
            name,
        )
        .unwrap(),
        options: SendFileOptions {
            kind,
            metadata: if kind == Some(MediaKind::Document) {
                Metadata::default()
            } else {
                Metadata {
                    width: Some(100),
                    height: Some(100),
                    ..Default::default()
                }
            },
            ..Default::default()
        },
    }
}

async fn before_upload<R>(gate: &Gate, future: impl Future<Output = R>) -> R {
    // The fake transport notifies the gate before reading a single byte.
    // Never release the gate: a regression cannot read or allocate virtual media.
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = future => result,
            () = gate.entered.notified() => panic!("unrepresentable media reached upload"),
        }
    })
    .await
    .unwrap()
}

async fn photo_size_is_checked_before_upload() {
    use numera_grammers_secret_chat::error::Error;

    let (manager, _, world, id) = seeded::ready(Options::default()).await;
    let gate = Arc::new(Gate::default());
    world.lock().unwrap().upload_gate = Some(Arc::clone(&gate));
    let BatchFileItem { source, options } = oversized_item(Some(MediaKind::Photo), "fixture.jpg");
    assert_eq!(
        before_upload(&gate, manager.send_file(id, source, options)).await,
        Err(Error::Media)
    );
    assert_eq!(
        before_upload(
            &gate,
            manager.send_files_batch(id, vec![oversized_item(None, "fixture.jpg")]),
        )
        .await,
        Err(Error::Media)
    );
    assert_eq!(
        before_upload(
            &gate,
            manager.send_files_batch_settled(
                id,
                vec![oversized_item(Some(MediaKind::Photo), "fixture.jpg")],
            ),
        )
        .await
        .unwrap(),
        vec![Err(Error::Media)]
    );
    assert_eq!(world.lock().unwrap().uploads, 0);
    manager.stop().await.unwrap();

    // Old documents retain the existing preflight limit.
    let mut chat = seeded::chat();
    chat.capability_layer = 101;
    chat.wrapper_layer = 101;
    let (manager, _, world, id) = seeded::ready_chat(chat, Options::default()).await;
    let gate = Arc::new(Gate::default());
    world.lock().unwrap().upload_gate = Some(Arc::clone(&gate));
    let BatchFileItem { source, options } =
        oversized_item(Some(MediaKind::Document), "fixture.bin");
    assert_eq!(
        before_upload(&gate, manager.send_file(id, source, options)).await,
        Err(Error::Media)
    );
    assert_eq!(world.lock().unwrap().uploads, 0);
    manager.stop().await.unwrap();

    // Verify the actual serialization boundary, including the modern document route.
    let key = FileKey::generate().unwrap();
    for kind in [MediaKind::Photo, MediaKind::Document] {
        for layer in [101, 143, 144] {
            for size in [MAX_PHOTO_SIZE, MAX_PHOTO_SIZE + 1] {
                let encoded = media::document_media(media::DocumentMediaInput {
                    kind,
                    name: "fixture",
                    mime: "application/octet-stream",
                    size,
                    layer,
                    key: &key,
                    caption: "",
                    metadata: &Metadata::default(),
                });
                let allowed = size <= MAX_PHOTO_SIZE
                    || (kind == MediaKind::Document && layer >= 143);
                assert_eq!(encoded.is_ok(), allowed);
            }
        }
    }
}

#[tokio::test]
async fn photo_as_voice_refused_before_upload() {
    let (a, _, world, id) = established().await;
    assert!(
        a.send_file(
            id,
            FileSource::bytes(vec![1; 32], "picture.jpg").unwrap(),
            SendFileOptions {
                kind: Some(MediaKind::VoiceNote),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(world.lock().unwrap().uploads, 0);
}
#[test]
fn unknown_kind_is_refused() {
    assert!(
        MediaKind::parse("hologram")
            .unwrap_err()
            .to_string()
            .contains("hologram")
    );
}
#[tokio::test]
async fn captionless_kinds_refuse_caption() {
    let (a, _, world, id) = established().await;
    for (name, kind) in [
        ("face.webp", MediaKind::Sticker),
        ("round.mp4", MediaKind::VideoNote),
    ] {
        let error = a
            .send_file(
                id,
                FileSource::bytes(vec![1; 32], name).unwrap(),
                SendFileOptions {
                    kind: Some(kind),
                    caption: "look".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains(kind.as_str()));
    }
    assert_eq!(world.lock().unwrap().uploads, 0);
}
#[tokio::test]
async fn audio_keeps_caption() {
    let (a, b, world, id) = established().await;
    let got = collected(&b);
    a.send_file(
        id,
        FileSource::bytes(vec![1; 32], "song.mp3").unwrap(),
        SendFileOptions {
            caption: "demo".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    assert_eq!(got.lock().unwrap()[0].text, "demo");
    assert!(
        matches!(got.lock().unwrap()[0].media.as_ref(),Some(enums::DecryptedMessageMedia::Document(m))if m.caption=="demo")
    );
}
#[tokio::test]
async fn video_metadata_and_preview_survive() {
    let (_, _, _, _, m) = sent(
        "clip.mp4",
        None,
        Metadata {
            duration: Some(3),
            width: Some(320),
            height: Some(240),
            thumbnail: Some(jpeg()),
            thumbnail_size: Some((90, 68)),
            ..Default::default()
        },
    )
    .await;
    assert!(attributes(&m).iter().any(
        |a| matches!(a,enums::DocumentAttribute::Video(a)if(a.duration,a.w,a.h)==(3,320,240))
    ));
    assert!(
        matches!(m.media.as_ref(),Some(enums::DecryptedMessageMedia::Document(d))if(d.thumb.clone(),d.thumb_w,d.thumb_h)==(jpeg(),90,68))
    );
}
#[tokio::test]
async fn voice_waveform_survives() {
    let (_, _, _, _, m) = sent(
        "note.ogg",
        Some(MediaKind::VoiceNote),
        Metadata {
            duration: Some(7),
            waveform: Some(vec![31; 63]),
            ..Default::default()
        },
    )
    .await;
    assert!(attributes(&m).iter().any(|a|matches!(a,enums::DocumentAttribute::Audio(a)if a.voice&&a.duration==7&&a.waveform==Some(vec![31;63]))));
}
#[tokio::test]
async fn song_metadata_survives() {
    let (_, _, _, _, m) = sent(
        "song.mp3",
        None,
        Metadata {
            duration: Some(200),
            title: Some("T".into()),
            performer: Some("P".into()),
            ..Default::default()
        },
    )
    .await;
    assert!(attributes(&m).iter().any(|a|matches!(a,enums::DocumentAttribute::Audio(a)if a.duration==200&&a.title.as_deref()==Some("T")&&a.performer.as_deref()==Some("P"))));
}
#[tokio::test]
async fn sticker_metadata_survives() {
    let (_, _, _, _, m) = sent(
        "s.webp",
        Some(MediaKind::Sticker),
        Metadata {
            width: Some(512),
            height: Some(512),
            sticker_alt: Some("🙂".into()),
            thumbnail: Some(webp()),
            thumbnail_size: Some((128, 128)),
            ..Default::default()
        },
    )
    .await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::Sticker(a)if a.alt=="🙂"))
    );
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::ImageSize(a)if(a.w,a.h)==(512,512)))
    );
}
#[tokio::test]
async fn photo_metadata_survives() {
    let (_, _, _, _, m) = sent(
        "p.jpg",
        None,
        Metadata {
            width: Some(800),
            height: Some(600),
            thumbnail: Some(jpeg()),
            thumbnail_size: Some((90, 68)),
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(
        m.media.as_ref(),
        Some(enums::DecryptedMessageMedia::Photo(p))
            if (p.w, p.h, p.thumb_w, p.thumb_h, p.size) == (800, 600, 90, 68, 5000)
                && p.thumb == jpeg()
    ));
}
#[tokio::test]
async fn animation_mp4_accepts_duration_and_emits_video_attr() {
    let (_, _, _, _, m) = sent(
        "clip.mp4",
        Some(MediaKind::Animation),
        Metadata {
            duration: Some(3),
            width: Some(848),
            height: Some(318),
            ..Default::default()
        },
    )
    .await;
    let attrs = attributes(&m);
    assert!(
        attrs
            .iter()
            .any(|a| matches!(a, enums::DocumentAttribute::Animated))
    );
    assert!(attrs.iter().any(
        |a| matches!(a, enums::DocumentAttribute::Video(v) if !v.round_message && (v.duration, v.w, v.h) == (3, 848, 318))
    ));
    assert!(
        attrs.iter().any(
            |a| matches!(a, enums::DocumentAttribute::ImageSize(s) if (s.w, s.h) == (848, 318))
        )
    );
}
#[tokio::test]
async fn omitted_metadata_changes_nothing() {
    let (_, _, _, _, m) = sent("clip.mp4", None, Metadata::default()).await;
    assert!(
        attributes(&m)
            .iter()
            .any(|a| matches!(a,enums::DocumentAttribute::Video(a)if(a.duration,a.w,a.h)==(0,0,0)))
    );
    assert!(
        matches!(m.media.as_ref(),Some(enums::DecryptedMessageMedia::Document(d))if d.thumb.is_empty()&&d.thumb_w==0&&d.thumb_h==0)
    );
}
macro_rules! bad_meta{($($name:ident=$n:expr),*)=>{$(#[tokio::test]async fn $name(){refused_metadata($n).await;})*};}
bad_meta!(
    bad_metadata_00 = 0,
    bad_metadata_01 = 1,
    bad_metadata_02 = 2,
    bad_metadata_03 = 3,
    bad_metadata_04 = 4,
    bad_metadata_05 = 5,
    bad_metadata_06 = 6,
    bad_metadata_07 = 7,
    bad_metadata_08 = 8,
    bad_metadata_09 = 9,
    bad_metadata_10 = 10,
    bad_metadata_11 = 11,
    bad_metadata_12 = 12,
    bad_metadata_13 = 13,
    bad_metadata_14 = 14,
    bad_metadata_15 = 15,
    bad_metadata_16 = 16
);
#[tokio::test]
async fn only_file_message_carries_reference() {
    let (a, b, world, id, m) = sent("photo.jpg", None, Metadata::default()).await;
    assert!(m.media_reference.is_some());
    let got = collected(&b);
    a.send_message(id, "text", Some(vec![]), None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    assert!(got.lock().unwrap()[0].media_reference.is_none());
}
#[tokio::test]
async fn reference_roundtrips_plain_data() {
    let (_, _, _, _, m) = sent("photo.jpg", None, Metadata::default()).await;
    let reference = m.media_reference.clone().unwrap();
    let restored = MediaReference::from_json(
        serde_json::from_str(&serde_json::to_string(&reference.to_json().unwrap()).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(restored, reference);
    assert_eq!(restored.size().unwrap(), 5000);
    assert_eq!(restored.mime_type().unwrap().as_deref(), Some("image/jpeg"));
}
#[tokio::test]
async fn saving_reference_writes_original_bytes() {
    let (_, b, _, _, m) = sent("photo.jpg", None, Metadata::default()).await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ref.jpg");
    b.save_file(m.media_reference.as_ref().unwrap(), &path)
        .await
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), vec![42; 5000]);
}
#[tokio::test]
async fn wrong_reference_fingerprint_writes_nothing() {
    let (_, b, world, _, m) = sent("photo.jpg", None, Metadata::default()).await;
    let mut reference = m.media_reference.clone().unwrap();
    let mut data = reference.to_json().unwrap();
    data["key_fingerprint"] = json!(data["key_fingerprint"].as_i64().unwrap() ^ 1);
    assert!(MediaReference::from_json(data).is_err());
    reference.key_fingerprint ^= 1;
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("missing").join("file.jpg");
    assert!(b.save_file(&reference, &destination).await.is_err());
    assert!(!destination.parent().unwrap().exists());
    assert_eq!(world.lock().unwrap().downloads, 0);
}
macro_rules! bad_reference{($($name:ident=$n:expr),*)=>{$(#[tokio::test]async fn $name(){damaged_reference($n).await;})*};}
bad_reference!(
    damaged_reference_0 = 0,
    damaged_reference_1 = 1,
    damaged_reference_2 = 2,
    damaged_reference_3 = 3,
    damaged_reference_4 = 4
);
#[tokio::test]
async fn reference_debug_never_reveals_key() {
    let (_, b, _, _, m) = sent("photo.jpg", None, Metadata::default()).await;
    let reference = m.media_reference.as_ref().unwrap();
    let parts = reference.validate().unwrap();
    let mut wrong = reference.clone();
    wrong.key_fingerprint ^= 1;
    let folder = tempfile::tempdir().unwrap();
    let error = b
        .save_file(&wrong, &folder.path().join("never"))
        .await
        .unwrap_err();
    let debug = format!("{reference:?} {m:?} {error} {error:?}");
    for secret in [parts.key.key(), parts.key.iv()] {
        let hex = hex::encode(secret);
        assert!(!debug.contains(&hex));
        assert!(!debug.contains(&hex[..16]));
    }
}
#[tokio::test]
async fn forward_reference_moves_no_bytes() {
    huge_file_requires_layer143();
    forward(false).await;
}
#[tokio::test]
async fn forward_message_moves_no_bytes() {
    forward_review::forward_observes_ttl_after_retry().await;
    old_peer_uses_old_document_shape();
    forward(true).await;
}
#[tokio::test]
async fn forward_without_file_is_refused_before_sending() {
    let (a, b, world, id) = established().await;
    let got = collected(&b);
    a.send_message(id, "plain", Some(vec![]), None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    let before = world.lock().unwrap().sent.len();
    let message = got.lock().unwrap()[0].clone();
    assert!(
        b.forward_message_file(id, &message, "", None)
            .await
            .is_err()
    );
    assert_eq!(world.lock().unwrap().sent.len(), before);
}
fn huge_file_requires_layer143() {
    let key = FileKey::generate().unwrap();
    let media = media::document_media(media::DocumentMediaInput {
        kind: MediaKind::Document,
        name: "large.bin",
        mime: "application/octet-stream",
        size: (1u64 << 31) + 1,
        layer: 144,
        key: &key,
        caption: "",
        metadata: &Metadata::default(),
    })
    .unwrap();
    let reference =
        MediaReference::from_parts(1, 77, 88, 1, key.fingerprint(), media.to_bytes()).unwrap();
    assert!(media::forwarded_media(&reference, 101, "").is_err());
    assert!(media::forwarded_media(&reference, 144, "").is_ok());
}
fn old_peer_uses_old_document_shape() {
    let key = FileKey::generate().unwrap();
    let media = media::document_media(media::DocumentMediaInput {
        kind: MediaKind::Document,
        name: "file.bin",
        mime: "application/octet-stream",
        size: 10,
        layer: 144,
        key: &key,
        caption: "",
        metadata: &Metadata::default(),
    })
    .unwrap();
    let reference =
        MediaReference::from_parts(1, 77, 88, 1, key.fingerprint(), media.to_bytes()).unwrap();
    assert!(matches!(
        media::forwarded_media(&reference, 101, "").unwrap(),
        enums::DecryptedMessageMedia::DocumentLegacy7afe8ae2(_)
    ));
}
