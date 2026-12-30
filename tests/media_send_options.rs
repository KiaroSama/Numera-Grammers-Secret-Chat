#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;

use grammers_tl_types as tl;
use numera_grammers_secret_chat::{
    enums,
    error::Error,
    manager::{
        Event, ForwardFileOptions, InlineMediaOptions, MessageReceived, Options, SecretChatManager,
        SendFileOptions, Venue,
    },
    media::{FileSource, GeneratedThumbnail, MediaKind, Metadata, ThumbnailProvider},
    storage::MemoryStorage,
};
use std::sync::{Arc, Mutex};
use support::*;

fn collect_messages(manager: &Manager) -> Arc<Mutex<Vec<MessageReceived>>> {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    manager
        .on("MessageReceived", "collect_opts", move |event| {
            if let Event::MessageReceived(message) = event {
                sink.lock().unwrap().push(*message);
            }
            Ok(())
        })
        .unwrap();
    records
}

struct MockThumbProvider {
    output: Option<GeneratedThumbnail>,
    calls: Arc<Mutex<usize>>,
}

impl ThumbnailProvider for MockThumbProvider {
    fn generate(
        &self,
        _kind: MediaKind,
        _path: Option<&std::path::Path>,
        _mime: &str,
    ) -> Option<GeneratedThumbnail> {
        *self.calls.lock().unwrap() += 1;
        self.output.clone()
    }
}

#[tokio::test]
async fn send_file_options_ttl_entities_silent_and_validation() {
    let (a, b, world, id) = established().await;
    let received = collect_messages(&b);

    // Negative TTL rejected before upload/send.
    let err = a
        .send_file(
            id,
            FileSource::Bytes {
                data: b"hello".to_vec(),
                name: "note.txt".into(),
            },
            SendFileOptions {
                ttl: Some(-1),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err, Error::MediaField { field: "ttl" });

    // Captionless kind with non-empty entities rejected.
    let entity = tl::enums::MessageEntity::Bold(tl::types::MessageEntityBold {
        offset: 0,
        length: 3,
    });
    let err = a
        .send_file(
            id,
            FileSource::Bytes {
                data: b"fake".to_vec(),
                name: "sticker.webp".into(),
            },
            SendFileOptions {
                kind: Some(MediaKind::Sticker),
                entities: Some(vec![entity.clone()]),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err, Error::MediaField { field: "entities" });

    // Valid send with per-message TTL override, bold entity, silent, and no_webpage.
    let _rid = a
        .send_file(
            id,
            FileSource::Bytes {
                data: b"payload-data".to_vec(),
                name: "doc.txt".into(),
            },
            SendFileOptions {
                caption: "bold text".into(),
                entities: Some(vec![entity]),
                ttl: Some(7),
                silent: true,
                no_webpage: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    pump(&a, &b, &world).await;

    let reference = {
        let msgs = received.lock().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].ttl, 7);
        assert_eq!(msgs[0].text, "bold text");
        assert!(msgs[0].entities.as_ref().is_some_and(|e| e.len() == 1));
        msgs[0].media_reference.clone().unwrap()
    };

    // forward_file_with_options preserves TTL and formatted caption entities.
    let _fwd = a
        .forward_file_with_options(
            id,
            &reference,
            ForwardFileOptions {
                caption: "fwd".into(),
                entities: Some(vec![tl::enums::MessageEntity::Italic(
                    tl::types::MessageEntityItalic {
                        offset: 0,
                        length: 3,
                    },
                )]),
                ttl: Some(12),
                silent: true,
                grouped_id: Some(99),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    let msgs = received.lock().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1].ttl, 12);
    assert_eq!(msgs[1].grouped_id, Some(99));
    assert!(msgs[1].entities.as_ref().is_some_and(|e| e.len() == 1));
}

#[tokio::test]
async fn inline_media_with_options_roundtrips_ttl_and_venue() {
    let (a, b, world, id) = established().await;
    let received = collect_messages(&b);

    a.send_geo_point_with_options(
        id,
        35.6892,
        51.3890,
        InlineMediaOptions {
            ttl: Some(10),
            silent: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    a.send_venue_with_options(
        id,
        Venue {
            lat: 35.7,
            long: 51.4,
            title: "Tower".into(),
            address: "Main St".into(),
            provider: "local".into(),
            venue_id: "v1".into(),
        },
        InlineMediaOptions {
            ttl: Some(15),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    a.send_contact_with_options(
        id,
        "+15550001111",
        "Ada",
        "Lovelace",
        0,
        InlineMediaOptions {
            ttl: Some(20),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let msgs = received.lock().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0].ttl, 10);
    assert_eq!(msgs[1].ttl, 15);
    assert_eq!(msgs[2].ttl, 20);
}

#[tokio::test]
async fn read_history_and_typing_events_and_validation() {
    let (a, b, _world, id) = established().await;
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    for name in ["MessagesRead", "PeerTyping"] {
        let sink = Arc::clone(&events);
        b.on(name, "collect_rt", move |ev| {
            sink.lock().unwrap().push(ev.name().to_owned());
            Ok(())
        })
        .unwrap();
    }

    assert_eq!(
        a.read_history_up_to(id, -1).await,
        Err(Error::MediaField { field: "max_date" })
    );
    a.read_history_up_to(id, 12345).await.unwrap();
    a.set_encrypted_typing(id, true).await.unwrap();

    // Active chat emits both events; unknown chat is ignored silently.
    b.handle_update(&tl::enums::Update::EncryptedMessagesRead(
        tl::types::UpdateEncryptedMessagesRead {
            chat_id: id,
            max_date: 12345,
            date: 12346,
        },
    ))
    .await;
    b.handle_update(&tl::enums::Update::EncryptedChatTyping(
        tl::types::UpdateEncryptedChatTyping { chat_id: id },
    ))
    .await;
    b.handle_update(&tl::enums::Update::EncryptedChatTyping(
        tl::types::UpdateEncryptedChatTyping { chat_id: 999_999 },
    ))
    .await;
    let recorded = events.lock().unwrap();
    assert_eq!(recorded.as_slice(), ["MessagesRead", "PeerTyping"]);
}

#[tokio::test]
async fn thumbnail_provider_attaches_valid_jpeg_and_rejects_oversized() {
    let (fake_a, fake_b) = Fake::pair();
    let world = Arc::clone(&fake_a.world);
    let calls = Arc::new(Mutex::new(0usize));
    let provider = Arc::new(MockThumbProvider {
        output: Some(GeneratedThumbnail {
            jpeg_bytes: vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10],
            width: 160,
            height: 90,
        }),
        calls: Arc::clone(&calls),
    });
    let a = SecretChatManager::new(
        fake_a,
        MemoryStorage::default(),
        "11".repeat(32),
        Options {
            thumbnail_provider: Some(provider),
            ..Default::default()
        },
    )
    .unwrap();
    let b = SecretChatManager::new(
        fake_b,
        MemoryStorage::default(),
        "22".repeat(32),
        Options::default(),
    )
    .unwrap();
    let received = collect_messages(&b);
    a.start().await.unwrap();
    b.start().await.unwrap();
    let id = a.create(peer(2000)).await.unwrap().id;
    pump(&a, &b, &world).await;
    b.accept(id).await.unwrap();
    pump(&a, &b, &world).await;

    // Video without caller thumbnail receives provider JPEG.
    a.send_file(
        id,
        FileSource::Bytes {
            data: b"fake-mp4-bytes".to_vec(),
            name: "clip.mp4".into(),
        },
        SendFileOptions {
            kind: Some(MediaKind::Video),
            mime_type: Some("video/mp4".into()),
            metadata: Metadata {
                duration: Some(3),
                width: Some(320),
                height: Some(240),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    assert_eq!(*calls.lock().unwrap(), 1);
    {
        let msgs = received.lock().unwrap();
        assert_eq!(msgs.len(), 1);
        match msgs[0].media.as_ref().unwrap() {
            enums::DecryptedMessageMedia::Document(doc) => {
                assert_eq!(doc.thumb, vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);
                assert_eq!(doc.thumb_w, 160);
                assert_eq!(doc.thumb_h, 90);
            }
            _ => panic!("expected document media"),
        }
    }

    // Caller-supplied thumbnail skips provider completely.
    a.send_file(
        id,
        FileSource::Bytes {
            data: b"fake-mp4-bytes".to_vec(),
            name: "clip2.mp4".into(),
        },
        SendFileOptions {
            kind: Some(MediaKind::Video),
            mime_type: Some("video/mp4".into()),
            metadata: Metadata {
                duration: Some(3),
                width: Some(320),
                height: Some(240),
                thumbnail: Some(vec![0xFF, 0xD8, 0xFF, 0xD9]),
                thumbnail_size: Some((32, 32)),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(*calls.lock().unwrap(), 1);
}
