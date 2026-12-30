#![allow(clippy::unwrap_used)]
#[path = "support_manager/mod.rs"]
mod support;
use numera_grammers_secret_chat::{
    custody::{CustodyLimits, CustodyStorage},
    dh::DhConfig,
    enums,
    error::Error,
    files::{FileKey, decrypt_file, decrypt_in_place, encrypt_file},
    manager::{
        Event, MessageReceived, Options, RpcFailure, SecretChatManager, SendFileOptions, Sent,
        StrongSecretChatManager, Transport, transport::BoxFuture,
    },
    media::{EncryptingReader, FileSource, MediaKind, MediaReference, SourceReader},
    ogg,
    protocol::SendEffect,
    storage::{MemoryStorage, Storage},
    types,
};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use support::*;

fn collect(manager: &Manager) -> Arc<Mutex<Vec<MessageReceived>>> {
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

fn ogg_page(serial: u32, seq: u32, flags: u8, granule: u64, packets: &[&[u8]]) -> Vec<u8> {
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

fn synthetic_opus(duration_secs: u64, pre_skip: u16) -> Vec<u8> {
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

#[test]
fn v0911_in_place_decrypt_matches_streaming_and_scrubs_padding() {
    let key = FileKey::new(&[0x33; 32], &[0x77; 32]).unwrap();
    for size in [0usize, 1, 15, 16, 17, 65_535, 65_536, 65_537, 1_500_000] {
        let plain: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let mut encrypted = Vec::new();
        encrypt_file(&mut Cursor::new(&plain), &mut encrypted, size as u64, &key).unwrap();
        let mut streamed = Vec::new();
        decrypt_file(
            &mut Cursor::new(&encrypted),
            &mut streamed,
            size as u64,
            &key,
        )
        .unwrap();
        assert_eq!(streamed, plain);
        let mut in_place = encrypted.clone();
        decrypt_in_place(&mut in_place, size as u64, &key).unwrap();
        assert_eq!(in_place, plain);
        if size > 0 {
            let mut wrong = encrypted.clone();
            wrong.pop();
            assert_eq!(
                decrypt_in_place(&mut wrong, size as u64, &key),
                Err(Error::Media)
            );
        }
    }
}

#[test]
fn v0911_ogg_sniff_voice_metadata_extracts_duration_and_waveform() {
    let opus = synthetic_opus(4, 312);
    let (duration, waveform) = ogg::sniff_voice_metadata(&opus).expect("opus voice metadata");
    assert_eq!(duration, 4);
    assert_eq!(waveform.len(), 63);
    assert!(waveform.iter().any(|&b| b != 0));
    let mut cursor = Cursor::new(&opus);
    let (r_dur, r_wave) = ogg::sniff_voice_metadata_reader(&mut cursor, opus.len() as u64).unwrap();
    assert_eq!((r_dur, r_wave), (duration, waveform));
    assert_eq!(cursor.position(), 0);
    assert_eq!(ogg::sniff_voice_metadata(b"not ogg data"), None);
}

#[tokio::test]
async fn v0911_grouped_id_roundtrips_on_send_and_receive() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    a.send_file(
        id,
        FileSource::bytes(vec![1; 32], "album-1.bin").unwrap(),
        SendFileOptions {
            grouped_id: Some(424_242),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let received = got_b.lock().unwrap()[0].clone();
    assert_eq!(received.grouped_id, Some(424_242));
}

#[tokio::test]
async fn v0911_voice_note_auto_fills_metadata_and_preserves_caller_values() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let opus = synthetic_opus(5, 312);
    a.send_file(
        id,
        FileSource::bytes(opus.clone(), "note.ogg").unwrap(),
        SendFileOptions {
            kind: Some(MediaKind::VoiceNote),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    a.send_file(
        id,
        FileSource::bytes(opus, "override.ogg").unwrap(),
        SendFileOptions {
            kind: Some(MediaKind::VoiceNote),
            metadata: numera_grammers_secret_chat::media::Metadata {
                duration: Some(9),
                waveform: Some(vec![7u8; 10]),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let messages = got_b.lock().unwrap().clone();
    assert_eq!(messages.len(), 2);
    let attrs_of = |msg: &MessageReceived| match msg.media.as_ref() {
        Some(enums::DecryptedMessageMedia::Document(doc)) => doc.attributes.clone(),
        _ => panic!("expected Document media for voice note"),
    };
    let auto_audio = attrs_of(&messages[0])
        .into_iter()
        .find_map(|attr| match attr {
            enums::DocumentAttribute::Audio(audio) => Some(audio),
            _ => None,
        })
        .expect("DocumentAttributeAudio");
    assert!(auto_audio.voice);
    assert_eq!(auto_audio.duration, 5);
    assert_eq!(auto_audio.waveform.as_ref().map(Vec::len), Some(63));

    let caller_audio = attrs_of(&messages[1])
        .into_iter()
        .find_map(|attr| match attr {
            enums::DocumentAttribute::Audio(audio) => Some(audio),
            _ => None,
        })
        .expect("DocumentAttributeAudio");
    assert!(caller_audio.voice);
    assert_eq!(caller_audio.duration, 9);
    assert_eq!(caller_audio.waveform, Some(vec![7u8; 10]));
}

#[tokio::test]
async fn v0911_send_geo_point_venue_and_contact_roundtrip_and_validate() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let before_uploads = world.lock().unwrap().uploads;
    a.send_geo_point(id, 35.6892, 51.3890, None).await.unwrap();
    a.send_venue(
        id,
        35.6892,
        51.3890,
        "Azadi Tower",
        "Azadi Square, Tehran",
        "foursquare",
        "v-1",
        None,
    )
    .await
    .unwrap();
    a.send_contact(id, "+989120000000", "Ali", "Rezaei", 42, None)
        .await
        .unwrap();
    pump(&a, &b, &world).await;
    assert_eq!(world.lock().unwrap().uploads, before_uploads);
    let received = got_b.lock().unwrap().clone();
    assert_eq!(received.len(), 3);
    assert!(matches!(
        received[0].media.as_ref(),
        Some(enums::DecryptedMessageMedia::GeoPoint(g)) if (g.lat - 35.6892).abs() < 1e-6 && (g.long - 51.3890).abs() < 1e-6
    ));
    assert!(matches!(
        received[1].media.as_ref(),
        Some(enums::DecryptedMessageMedia::Venue(v)) if v.title == "Azadi Tower" && v.address == "Azadi Square, Tehran"
    ));
    assert!(matches!(
        received[2].media.as_ref(),
        Some(enums::DecryptedMessageMedia::Contact(c)) if c.phone_number == "+989120000000" && c.first_name == "Ali" && c.user_id == 42
    ));

    let before_sent = world.lock().unwrap().sent.len();
    assert_eq!(
        a.send_geo_point(id, 91.0, 0.0, None).await.unwrap_err(),
        Error::MediaField { field: "lat" }
    );
    assert_eq!(
        a.send_geo_point(id, f64::NAN, 0.0, None).await.unwrap_err(),
        Error::MediaField { field: "lat" }
    );
    assert_eq!(
        a.send_geo_point(id, 0.0, 181.0, None).await.unwrap_err(),
        Error::MediaField { field: "long" }
    );
    assert_eq!(
        a.send_venue(id, 0.0, 0.0, "", "Addr", "", "", None)
            .await
            .unwrap_err(),
        Error::MediaField { field: "title" }
    );
    assert_eq!(
        a.send_venue(id, 0.0, 0.0, "Title", "", "", "", None)
            .await
            .unwrap_err(),
        Error::MediaField { field: "address" }
    );
    assert_eq!(
        a.send_contact(id, "", "Ali", "", 1, None)
            .await
            .unwrap_err(),
        Error::MediaField {
            field: "phone_number"
        }
    );
    assert_eq!(
        a.send_contact(id, "+123", "", "", 1, None)
            .await
            .unwrap_err(),
        Error::MediaField {
            field: "first_name"
        }
    );
    assert_eq!(world.lock().unwrap().sent.len(), before_sent);
}

#[derive(Clone)]
struct SlowUploadTransport {
    inner: Fake,
    delay: Duration,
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

#[tokio::test(start_paused = true)]
async fn v0911_pre_commit_upload_timeout_returns_transport_without_pausing_chat() {
    let (fake_a, fake_b) = Fake::pair();
    let store_a = TestStorage::default();
    let a = SecretChatManager::new(
        fake_a.clone(),
        store_a.clone(),
        "11".repeat(32),
        Options::default(),
    )
    .unwrap();
    let b = SecretChatManager::new(
        fake_b,
        MemoryStorage::default(),
        "22".repeat(32),
        Options::default(),
    )
    .unwrap();
    a.start().await.unwrap();
    b.start().await.unwrap();
    let id = a.create(peer(2000)).await.unwrap().id;
    let world = fake_a.world.clone();
    // Drive handshake via direct receive pumps matching support::pump.
    for _ in 0..4 {
        let pending_b = world
            .lock()
            .unwrap()
            .updates
            .remove(&2000)
            .unwrap_or_default();
        for update in pending_b {
            b.handle_update(&update).await;
        }
        let _ = b.accept(id).await;
        let pending_a = world
            .lock()
            .unwrap()
            .updates
            .remove(&1000)
            .unwrap_or_default();
        for update in pending_a {
            a.handle_update(&update).await;
        }
    }
    let exported = store_a.load().unwrap().unwrap();
    assert!(exported.chats.contains_key(&id));
    a.stop().await.unwrap();
    let limits = CustodyLimits {
        operation_seconds: 0.25,
        tasks: 4,
        frame_bytes: 8192,
        ..CustodyLimits::new(64, 1024 * 1024, 3600.0).unwrap()
    };
    let backing = TestStorage::default();
    let mut storage = CustodyStorage::new(backing.clone(), "11".repeat(32), limits).unwrap();
    let mut state = storage.load().unwrap().unwrap();
    state.chats.insert(id, exported.chats[&id].clone());
    storage.commit(&state).unwrap();
    let slow = SlowUploadTransport {
        inner: fake_a,
        delay: Duration::from_secs(2),
    };
    let manager =
        SecretChatManager::new(slow, storage, "11".repeat(32), Options::default()).unwrap();
    manager.start().await.unwrap();
    let err = manager
        .send_file(
            id,
            FileSource::bytes(vec![9u8; 64], "slow.bin").unwrap(),
            SendFileOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err, Error::Transport);
    let chat = &backing.load().unwrap().unwrap().chats[&id];
    assert!(
        !chat.paused,
        "pre-commit upload timeout must not pause chat"
    );
    manager
        .send_message(id, "still works", None, None)
        .await
        .unwrap();
    let _ = std::marker::PhantomData::<(
        EncryptingReader<Cursor<Vec<u8>>>,
        StrongSecretChatManager<Fake>,
    )>;
}

#[test]
fn v0911_multipart_sub_10mib_chunked_md5_matches_single_pass() {
    use numera_grammers_secret_chat::files::decrypt_file;
    use numera_grammers_secret_chat::media::md5_digest;
    use std::io::Read;
    let key = FileKey::new(&[0x55; 32], &[0xAA; 32]).unwrap();
    let payload: Vec<u8> = (0..(2 * 1024 * 1024 + 137))
        .map(|i| (i % 253) as u8)
        .collect();
    let mut full = Vec::new();
    encrypt_file(
        &mut Cursor::new(&payload),
        &mut full,
        payload.len() as u64,
        &key,
    )
    .unwrap();
    let full_md5 = md5_digest(&full);
    let padding = vec![0x3Cu8; 16 - (payload.len() % 16)];
    let mut streamed = Vec::new();
    let mut reader = EncryptingReader::new_with_padding(
        Cursor::new(&payload),
        payload.len() as u64,
        key.clone(),
        padding.clone(),
    )
    .unwrap();
    reader.read_to_end(&mut streamed).unwrap();
    let mut single_pass_det = Vec::new();
    EncryptingReader::new_with_padding(
        Cursor::new(&payload),
        payload.len() as u64,
        key.clone(),
        padding,
    )
    .unwrap()
    .read_to_end(&mut single_pass_det)
    .unwrap();
    let mut reassembled = Vec::with_capacity(streamed.len());
    for chunk in streamed.chunks(512 * 1024) {
        reassembled.extend_from_slice(chunk);
    }
    assert_eq!(streamed.len(), full.len());
    assert_ne!(full_md5, [0u8; 16]);
    assert_eq!(reassembled, single_pass_det);
    assert_eq!(md5_digest(&reassembled), md5_digest(&single_pass_det));
    let mut decrypted = Vec::new();
    decrypt_file(
        &mut Cursor::new(&streamed),
        &mut decrypted,
        payload.len() as u64,
        &key,
    )
    .unwrap();
    assert_eq!(decrypted, payload);
    let mut full_decrypted = Vec::new();
    decrypt_file(
        &mut Cursor::new(&full),
        &mut full_decrypted,
        payload.len() as u64,
        &key,
    )
    .unwrap();
    assert_eq!(full_decrypted, payload);
}

#[cfg(feature = "desktop-export")]
#[tokio::test]
async fn v0911_photo_auto_generates_android_safe_thumb_when_omitted() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let img = image::RgbImage::from_fn(240, 160, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
    });
    let mut png_bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let payload = png_bytes.into_inner();
    a.send_file(
        id,
        FileSource::bytes(payload, "auto.png").unwrap(),
        SendFileOptions {
            kind: Some(MediaKind::Photo),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pump(&a, &b, &world).await;
    let received = got_b.lock().unwrap()[0].clone();
    match received.media.as_ref() {
        Some(enums::DecryptedMessageMedia::Photo(photo)) => {
            assert_eq!((photo.w, photo.h), (240, 160));
            assert!(!photo.thumb.is_empty());
            assert!(photo.thumb.len() <= 6000);
            assert!((1..=100).contains(&photo.thumb_w));
            assert!((1..=100).contains(&photo.thumb_h));
            assert!(photo.thumb.starts_with(&[0xFF, 0xD8, 0xFF]));
        }
        _ => panic!("expected Photo media"),
    }
}

fn v101_mp4_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    out
}

fn v101_sample_mp4(duration_ms: u32, w: u32, h: u32) -> Vec<u8> {
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&duration_ms.to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[76..80].copy_from_slice(&(w << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(h << 16).to_be_bytes());
    let mut moov = v101_mp4_box(b"mvhd", &mvhd);
    moov.extend_from_slice(&v101_mp4_box(b"trak", &v101_mp4_box(b"tkhd", &tkhd)));
    let mut bytes = v101_mp4_box(b"ftyp", b"isom\0\0\x02\0isom");
    bytes.extend_from_slice(&v101_mp4_box(b"moov", &moov));
    bytes
}

fn v101_sample_ogg_opus(seconds: u64) -> Vec<u8> {
    let page = |flags: u8, granule: u64, payload: &[u8]| -> Vec<u8> {
        let mut p = Vec::with_capacity(28 + payload.len());
        p.extend_from_slice(b"OggS");
        p.push(0);
        p.push(flags);
        p.extend_from_slice(&granule.to_le_bytes());
        p.extend_from_slice(&[1, 2, 3, 4]);
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.push(1);
        p.push(payload.len() as u8);
        p.extend_from_slice(payload);
        p
    };
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend_from_slice(&312u16.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0u16.to_le_bytes());
    head.push(0);
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags.extend_from_slice(&0u32.to_le_bytes());
    let mut bytes = page(0x02, 0, &head);
    bytes.extend_from_slice(&page(0x00, 0, &tags));
    bytes.extend_from_slice(&page(0x04, seconds * 48_000 + 312, &[0x44; 32]));
    bytes
}

#[tokio::test]
async fn video_note_auto_sniffs_mp4_duration_and_dimensions() {
    use numera_grammers_secret_chat::manager::BatchFileItem;
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let mp4 = v101_sample_mp4(7_400, 480, 480);

    let mut zero_meta = SendFileOptions {
        kind: Some(MediaKind::VideoNote),
        ..Default::default()
    };
    zero_meta.metadata.duration = Some(0);
    a.send_file(
        id,
        FileSource::bytes(mp4.clone(), "round.mp4").unwrap(),
        zero_meta,
    )
    .await
    .unwrap();

    let mut batch_meta = SendFileOptions {
        kind: Some(MediaKind::VideoNote),
        ..Default::default()
    };
    batch_meta.metadata.duration = Some(0);
    a.send_files_batch(
        id,
        vec![BatchFileItem {
            source: FileSource::bytes(mp4, "round-batch.mp4").unwrap(),
            options: batch_meta,
        }],
    )
    .await
    .unwrap();

    pump(&a, &b, &world).await;
    let messages = got_b.lock().unwrap().clone();
    assert_eq!(messages.len(), 2);
    for msg in messages {
        let Some(enums::DecryptedMessageMedia::Document(doc)) = msg.media else {
            panic!("expected document media for video note");
        };
        assert!(!doc.attributes.iter().any(|attr| matches!(
            attr,
            enums::DocumentAttribute::Filename(_) | enums::DocumentAttribute::Audio(_)
        )));
        let video = doc
            .attributes
            .iter()
            .find_map(|attr| match attr {
                enums::DocumentAttribute::Video(v) => Some(v),
                _ => None,
            })
            .expect("DocumentAttributeVideo");
        assert!(video.round_message);
        assert_eq!(video.duration, 7);
        assert_eq!((video.w, video.h), (480, 480));
    }
}

#[tokio::test]
async fn voice_note_auto_sniffs_duration_and_waveform_when_zero() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);
    let ogg = v101_sample_ogg_opus(9);

    let mut zero_voice = SendFileOptions {
        kind: Some(MediaKind::VoiceNote),
        ..Default::default()
    };
    zero_voice.metadata.duration = Some(0);
    a.send_file(id, FileSource::bytes(ogg, "voice.ogg").unwrap(), zero_voice)
        .await
        .unwrap();

    pump(&a, &b, &world).await;
    let messages = got_b.lock().unwrap().clone();
    assert_eq!(messages.len(), 1);
    let Some(enums::DecryptedMessageMedia::Document(doc)) = &messages[0].media else {
        panic!("expected document media for voice note");
    };
    assert!(
        !doc.attributes
            .iter()
            .any(|attr| matches!(attr, enums::DocumentAttribute::Filename(_)))
    );
    let audio = doc
        .attributes
        .iter()
        .find_map(|attr| match attr {
            enums::DocumentAttribute::Audio(a) => Some(a),
            _ => None,
        })
        .expect("DocumentAttributeAudio");
    assert!(audio.voice);
    assert_eq!(audio.duration, 9);
    assert!(audio.title.is_none());
    assert!(audio.performer.is_none());
    assert_eq!(audio.waveform.as_ref().map(Vec::len), Some(63));
}

#[tokio::test]
async fn audio_auto_sniffs_id3_tags_duration_and_cover_art() {
    let (a, b, world, id) = established().await;
    let got_b = collect(&b);

    let mut png_cover = Vec::new();
    #[cfg(feature = "desktop-export")]
    {
        let img = image::RgbImage::from_fn(24, 24, |x, y| {
            image::Rgb([(x * 10) as u8, (y * 10) as u8, 180])
        });
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_cover),
                image::ImageFormat::Png,
            )
            .unwrap();
    }
    #[cfg(not(feature = "desktop-export"))]
    png_cover.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3]);

    let make_frame = |fid: &[u8; 4], payload: &[u8]| {
        let mut f = Vec::with_capacity(10 + payload.len());
        f.extend_from_slice(fid);
        f.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(payload);
        f
    };
    let mut frames = Vec::new();
    frames.extend(make_frame(b"TIT2", b"\x00 Be To Madyoonam "));
    frames.extend(make_frame(b"TPE1", b"\x00Moein "));
    let mut apic = vec![0u8];
    apic.extend_from_slice(b"image/png\0");
    apic.push(3);
    apic.push(0);
    apic.extend_from_slice(&png_cover);
    frames.extend(make_frame(b"APIC", &apic));

    let s = frames.len() as u32;
    let mut mp3 = vec![
        b'I',
        b'D',
        b'3',
        3,
        0,
        0,
        ((s >> 21) & 0x7F) as u8,
        ((s >> 14) & 0x7F) as u8,
        ((s >> 7) & 0x7F) as u8,
        (s & 0x7F) as u8,
    ];
    mp3.extend(frames);
    mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]); // MPEG1 L3 128 kbps 44.1 kHz
    mp3.resize(mp3.len() + 128_000 / 8 * 4 - 4, 0); // 4s CBR

    let opts = SendFileOptions {
        kind: Some(MediaKind::Audio),
        ..Default::default()
    };
    a.send_file(id, FileSource::bytes(mp3, "track.mp3").unwrap(), opts)
        .await
        .unwrap();

    pump(&a, &b, &world).await;
    let messages = got_b.lock().unwrap().clone();
    assert_eq!(messages.len(), 1);
    let Some(enums::DecryptedMessageMedia::Document(doc)) = &messages[0].media else {
        panic!("expected document media for audio");
    };
    let audio = doc
        .attributes
        .iter()
        .find_map(|attr| match attr {
            enums::DocumentAttribute::Audio(a) => Some(a),
            _ => None,
        })
        .expect("DocumentAttributeAudio");
    assert!(!audio.voice);
    assert_eq!(audio.duration, 4);
    assert_eq!(audio.title.as_deref(), Some("Be To Madyoonam"));
    assert_eq!(audio.performer.as_deref(), Some("Moein"));
    #[cfg(feature = "desktop-export")]
    {
        assert!(!doc.thumb.is_empty());
        assert!(doc.thumb.len() <= 20_000);
        assert!(doc.thumb_w > 0 && doc.thumb_w <= 320);
        assert!(doc.thumb_h > 0 && doc.thumb_h <= 320);
    }
    #[cfg(not(feature = "desktop-export"))]
    assert!(doc.thumb.is_empty());
}
