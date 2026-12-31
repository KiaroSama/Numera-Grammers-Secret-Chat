use numera_grammers_secret_chat::{
    Serializable, enums,
    manager::{Event, MessageReceived, SendFileOptions},
    media::{self, FileSource, MediaKind, MediaReference, Metadata},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use super::support::{Manager, World, established, peer, pump};

pub(super) fn jpeg() -> Vec<u8> {
    let mut data = vec![255, 216, 255, 224];
    data.resize(64, 0);
    data
}
pub(super) fn webp() -> Vec<u8> {
    let mut data = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
    data.resize(66, 0);
    data
}
pub(super) fn collected(manager: &Manager) -> Arc<Mutex<Vec<MessageReceived>>> {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    manager
        .on("MessageReceived", "collect_media", move |event| {
            if let Event::MessageReceived(message) = event {
                sink.lock().unwrap().push(*message);
            }
            Ok(())
        })
        .unwrap();
    records
}
pub(super) async fn sent(
    name: &str,
    kind: Option<MediaKind>,
    metadata: Metadata,
) -> (Manager, Manager, Arc<Mutex<World>>, i32, MessageReceived) {
    let (a, b, world, id) = established().await;
    let got = collected(&b);
    a.send_file(
        id,
        FileSource::bytes(vec![42; 5000], name).unwrap(),
        SendFileOptions {
            kind,
            metadata,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let message = got.lock().unwrap()[0].clone();
    (a, b, world, id, message)
}
pub(super) fn attributes(message: &MessageReceived) -> &[enums::DocumentAttribute] {
    match message.media.as_ref().unwrap() {
        enums::DecryptedMessageMedia::Document(m) => &m.attributes,
        enums::DecryptedMessageMedia::DocumentLegacy7afe8ae2(m) => &m.attributes,
        _ => panic!("Expected document-shaped media"),
    }
}
fn bad_metadata(index: usize) -> (MediaKind, Value) {
    let values = vec![
        (MediaKind::Photo, json!({"waveform":[1]})),
        (MediaKind::Photo, json!({"duration":3})),
        (MediaKind::Document, json!({"width":10})),
        (MediaKind::Audio, json!({"sticker_alt":"x"})),
        (MediaKind::Video, json!({"title":"T"})),
        (MediaKind::Video, json!({"duration":-1})),
        (MediaKind::Video, json!({"width":2147483648u64})),
        (MediaKind::Video, json!({"duration":true})),
        (MediaKind::Video, json!({"thumbnail":jpeg()})),
        (MediaKind::Video, json!({"thumbnail_size":[90,68]})),
        (
            MediaKind::Video,
            json!({"thumbnail":jpeg(),"thumbnail_size":[321,10]}),
        ),
        (
            MediaKind::Video,
            json!({"thumbnail":jpeg(),"thumbnail_size":[0,10]}),
        ),
        (
            MediaKind::Video,
            json!({"thumbnail":vec![0;200*1024+3],"thumbnail_size":[9,9]}),
        ),
        (
            MediaKind::Video,
            json!({"thumbnail":b"not an image".to_vec(),"thumbnail_size":[9,9]}),
        ),
        (
            MediaKind::Video,
            json!({"thumbnail":webp(),"thumbnail_size":[9,9]}),
        ),
        (MediaKind::VoiceNote, json!({"waveform":vec![0;64]})),
        (MediaKind::Audio, json!({"title":5})),
    ];
    values.into_iter().nth(index).unwrap()
}
pub(super) async fn refused_metadata(index: usize) {
    let (kind, value) = bad_metadata(index);
    assert!(Metadata::from_json(value.clone(), kind).is_err());
    if let Ok(metadata) = serde_json::from_value::<Metadata>(value) {
        let (a, _, world, id) = established().await;
        let name = match kind {
            MediaKind::Photo => "image.jpg",
            MediaKind::Audio => "song.mp3",
            MediaKind::VoiceNote => "voice.ogg",
            MediaKind::Document => "data.bin",
            _ => "video.mp4",
        };
        assert!(
            a.send_file(
                id,
                FileSource::bytes(vec![1; 32], name).unwrap(),
                SendFileOptions {
                    kind: Some(kind),
                    metadata,
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        assert_eq!(world.lock().unwrap().uploads, 0);
    }
}
pub(super) async fn damaged_reference(index: usize) {
    let (_, _, _, _, m) = sent("photo.jpg", None, Metadata::default()).await;
    let mut data = m.media_reference.clone().unwrap().to_json().unwrap();
    let changes = [
        ("version", json!(2)),
        ("chat_id", json!("1")),
        ("file_id", Value::Null),
        ("media", json!("zz")),
        ("media", json!("00")),
    ];
    data[changes[index].0] = changes[index].1.clone();
    let error = MediaReference::from_json(data).unwrap_err();
    assert!(!error.to_string().contains("2a2a2a"));
}
pub(super) async fn forward(as_message: bool) {
    let (a, b, world, old_id, m) = sent(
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
    let id = b.create(peer(1000)).await.unwrap().id;
    pump(&a, &b, &world).await;
    a.accept(id).await.unwrap();
    pump(&a, &b, &world).await;
    assert_ne!(old_id, id);
    let got = collected(&a);
    let (before_upload, before_download) = {
        let w = world.lock().unwrap();
        (w.uploads, w.downloads)
    };
    if as_message {
        b.forward_message_file(id, &m, "fwd", Some(42))
            .await
            .unwrap();
    } else {
        b.forward_file(id, m.media_reference.as_ref().unwrap(), "fwd", Some(42))
            .await
            .unwrap();
    }
    pump(&a, &b, &world).await;
    assert_eq!(
        {
            let w = world.lock().unwrap();
            (w.uploads, w.downloads)
        },
        (before_upload, before_download)
    );
    let arrived = got.lock().unwrap()[0].clone();
    assert_eq!(arrived.chat_id, id);
    assert_eq!(arrived.text, "fwd");
    assert_eq!(arrived.reply_to, Some(42));
    let original = media::file_parts(m.media.as_ref().unwrap()).unwrap();
    let forwarded = media::file_parts(arrived.media.as_ref().unwrap()).unwrap();
    assert_eq!(original.key.key(), forwarded.key.key());
    assert_eq!(original.key.iv(), forwarded.key.iv());
    assert_eq!(original.size, forwarded.size);
    assert_eq!(original.mime_type, forwarded.mime_type);
    assert_eq!(
        attributes(&m)
            .iter()
            .map(Serializable::to_bytes)
            .collect::<Vec<_>>(),
        attributes(&arrived)
            .iter()
            .map(Serializable::to_bytes)
            .collect::<Vec<_>>()
    );
    let original_ref = m.media_reference.as_ref().unwrap();
    let forwarded_ref = arrived.media_reference.as_ref().unwrap();
    assert_eq!(
        (forwarded_ref.file_id, forwarded_ref.access_hash),
        (original_ref.file_id, original_ref.access_hash)
    );
    if let (
        Some(enums::DecryptedMessageMedia::Document(a)),
        Some(enums::DecryptedMessageMedia::Document(b)),
    ) = (&m.media, &arrived.media)
    {
        assert_eq!(
            (&a.thumb, a.thumb_w, a.thumb_h),
            (&b.thumb, b.thumb_w, b.thumb_h)
        );
    }
    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("forwarded.mp4");
    a.save_message_file(&arrived, &destination).await.unwrap();
    assert_eq!(std::fs::read(destination).unwrap(), vec![42; 5000]);
}
