use super::*;
use crate::manager::transport::Transport;
use grammers_session::storages::MemorySession;

fn dropped_client() -> Client {
    let grammers_mtsender::SenderPool { handle, .. } =
        grammers_mtsender::SenderPool::new(Arc::new(MemorySession::default()), 123);
    Client::new(handle)
}

#[test]
fn grammers_wire_and_binding_helpers_cover_all_variants() {
    // Update::NewEncryptedMessage with Empty and File encrypted file variants.
    let msg_empty = tl::enums::Update::NewEncryptedMessage(tl::types::UpdateNewEncryptedMessage {
        message: tl::enums::EncryptedMessage::Message(tl::types::EncryptedMessage {
            random_id: 1,
            chat_id: 7,
            date: 100,
            bytes: vec![1, 2, 3],
            file: tl::enums::EncryptedFile::Empty,
        }),
        qts: 1,
    });
    assert!(matches!(
        GrammersTransport::adapt_update(&msg_empty),
        Some(IncomingWireUpdate::NewEncryptedMessage {
            chat_id: 7,
            date: 100,
            file: None,
            ..
        })
    ));

    let msg_file = tl::enums::Update::NewEncryptedMessage(tl::types::UpdateNewEncryptedMessage {
        message: tl::enums::EncryptedMessage::Service(tl::types::EncryptedMessageService {
            random_id: 2,
            chat_id: 8,
            date: 101,
            bytes: vec![4, 5],
        }),
        qts: 2,
    });
    assert!(matches!(
        GrammersTransport::adapt_update(&msg_file),
        Some(IncomingWireUpdate::NewEncryptedMessage {
            chat_id: 8,
            file: None,
            ..
        })
    ));

    let ef = tl::enums::EncryptedFile::File(tl::types::EncryptedFile {
        id: 11,
        access_hash: 22,
        size: 33,
        dc_id: 4,
        key_fingerprint: 55,
    });
    assert_eq!(
        from_file(&ef),
        Some(EncryptedFileRef {
            id: 11,
            access_hash: 22,
            size: 33,
            dc_id: 4,
            key_fingerprint: 55,
        })
    );
    assert_eq!(from_file(&tl::enums::EncryptedFile::Empty), None);

    // Update::Encryption across all 5 EncryptedChat variants.
    let chats = [
        tl::enums::EncryptedChat::Empty(tl::types::EncryptedChatEmpty { id: 1 }),
        tl::enums::EncryptedChat::Waiting(tl::types::EncryptedChatWaiting {
            id: 2,
            access_hash: 3,
            date: 4,
            admin_id: 5,
            participant_id: 6,
        }),
        tl::enums::EncryptedChat::Requested(tl::types::EncryptedChatRequested {
            folder_id: None,
            id: 3,
            access_hash: 4,
            date: 5,
            admin_id: 6,
            participant_id: 7,
            g_a: vec![9],
        }),
        tl::enums::EncryptedChat::Chat(tl::types::EncryptedChat {
            id: 4,
            access_hash: 5,
            date: 6,
            admin_id: 7,
            participant_id: 8,
            g_a_or_b: vec![10],
            key_fingerprint: 11,
        }),
        tl::enums::EncryptedChat::Discarded(tl::types::EncryptedChatDiscarded {
            history_deleted: true,
            id: 5,
        }),
    ];
    for chat in chats {
        let upd = tl::enums::Update::Encryption(tl::types::UpdateEncryption { chat, date: 10 });
        assert!(matches!(
            GrammersTransport::adapt_update(&upd),
            Some(IncomingWireUpdate::ChatUpdate(_))
        ));
    }

    // Non-secret update yields None.
    let other = tl::enums::Update::UserStatus(tl::types::UpdateUserStatus {
        user_id: 1,
        status: tl::enums::UserStatus::Empty,
    });
    assert!(GrammersTransport::adapt_update(&other).is_none());

    // wire_id, peer, confirm_message, cache_error, rejected, compute_v2_authorization_identity.
    assert_eq!(wire_id(42).unwrap(), 42);
    assert!(wire_id(0).is_err());
    assert!(wire_id(i64::from(i32::MAX) + 1).is_err());
    let p = peer(7, 99);
    assert!(matches!(p, tl::enums::InputEncryptedChat::Chat(_)));
    let sent_msg = tl::enums::messages::SentEncryptedMessage::Message(
        tl::types::messages::SentEncryptedMessage { date: 1 },
    );
    let sent_file = tl::enums::messages::SentEncryptedMessage::SentEncryptedFile(
        tl::types::messages::SentEncryptedFile {
            date: 1,
            file: tl::enums::EncryptedFile::Empty,
        },
    );
    assert!(confirm_message(sent_msg, 7).is_ok());
    assert!(confirm_message(sent_file, 7).is_err());
    assert!(matches!(
        cache_error(),
        SecretChatError::ParameterRejected { .. }
    ));
    let digest = compute_v2_authorization_identity(123, [0xab; 32], 2, "gen-1");
    assert_eq!(digest.len(), 64);

    // binding::current_authorization validation branches.
    let make_auth = |current, password_pending, unconfirmed, encrypted_requests_disabled| {
        tl::enums::Authorization::Authorization(tl::types::Authorization {
            current,
            official_app: true,
            password_pending,
            encrypted_requests_disabled,
            call_requests_disabled: false,
            unconfirmed,
            sim_bind_primary: false,
            hash: 1,
            device_model: "d".into(),
            platform: "p".into(),
            system_version: "s".into(),
            api_id: 1,
            app_name: "a".into(),
            app_version: "1".into(),
            date_created: 1,
            date_active: 1,
            ip: "127.0.0.1".into(),
            country: "XX".into(),
            region: String::new(),
        })
    };
    assert!(binding::current_authorization(&[]).is_err());
    assert!(binding::current_authorization(&[make_auth(true, false, false, false)]).is_ok());
    assert!(
        binding::current_authorization(&[
            make_auth(true, false, false, false),
            make_auth(true, false, false, false),
        ])
        .is_err()
    );
    assert!(binding::current_authorization(&[make_auth(true, true, false, false)]).is_err());
    assert!(binding::current_authorization(&[make_auth(true, false, true, false)]).is_err());
    assert!(binding::current_authorization(&[make_auth(true, false, false, true)]).is_err());
}

#[tokio::test]
async fn grammers_bf_adapter_and_establishment_offline_paths() {
    let client = dropped_client();
    let transport = GrammersTransport::new(client.clone());
    assert!(transport.register_chat(0, 1).is_err());
    assert!(transport.register_chat(7, 99).is_ok());
    assert!(transport.require_strong_ingress().is_err());
    assert!(Transport::requires_verified_binding(&transport));
    assert!(Transport::drain_io(&transport).await.is_ok());
    assert!(Transport::resume_io(&transport).is_ok());
    assert!(binding::authorization_key_snapshot(&client).is_err());
    assert!(binding::query_authorization(&client).await.is_err());
    assert!(transport.verified_binding("gen").await.is_err());
    assert!(Transport::authorization_digest(&transport).await.is_err());
    assert!(Transport::dh_config(&transport).await.is_err());
    assert!(
        Transport::request(&transport, tl::enums::InputUser::Empty, 1, vec![1])
            .await
            .is_err()
    );
    assert!(
        Transport::accept(&transport, 7, 99, vec![1], 0)
            .await
            .is_err()
    );
    assert!(Transport::discard(&transport, 7, true).await.is_err());
    assert!(
        Transport::read_encrypted_history(&transport, 7, 99, 1)
            .await
            .is_err()
    );
    assert!(
        Transport::set_encrypted_typing(&transport, 7, 99, true)
            .await
            .is_err()
    );

    // Direct GrammersTransport wrappers and SecretTransport / Transport offline paths.
    use crate::manager::SecretTransport;
    assert!(transport.dh_config().await.is_err());
    assert!(
        transport
            .request_encryption(tl::enums::InputUser::Empty, 1, vec![1])
            .await
            .is_err()
    );
    assert!(
        transport
            .accept_encryption(7, 99, vec![1], 0)
            .await
            .is_err()
    );
    assert!(transport.discard(7, true).await.is_err());
    let dummy_effect = crate::protocol::SendEffect {
        chat_id: 7,
        access_hash: 99,
        outgoing: crate::chat::Outgoing {
            seq_no: 0,
            random_id: 1,
            frame: vec![1, 2, 3],
            body: Vec::new(),
            failures: 0,
            service: false,
            file: None,
            pending: false,
            obligation_generation: 0,
        },
    };
    assert!(transport.send(&dummy_effect).await.is_err());
    assert!(Transport::send(&transport, &dummy_effect).await.is_err());
    let mut service_effect = dummy_effect;
    service_effect.outgoing.service = true;
    assert!(Transport::send(&transport, &service_effect).await.is_err());

    let no_retry = crate::media::TransferConfig {
        part_retries: 0,
        max_flood_wait_seconds: 0,
        ..Default::default()
    };
    let key = crate::files::FileKey::generate().unwrap();
    let mut src = crate::media::FileSource::Bytes {
        data: vec![0x42; 32],
        name: "x.bin".into(),
    }
    .open()
    .unwrap();
    assert!(
        crate::media::scope_transfer(
            no_retry,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Transport::upload(&transport, &mut src, &key),
        )
        .await
        .is_err()
    );
    let media_doc = crate::types::DecryptedMessageMediaDocument {
        thumb: Vec::new(),
        thumb_w: 0,
        thumb_h: 0,
        mime_type: "application/octet-stream".into(),
        size: 32,
        key: key.key().to_vec(),
        iv: key.iv().to_vec(),
        attributes: Vec::new(),
        caption: String::new(),
    }
    .into();
    let mref = crate::media::MediaReference::new(
        7,
        &tl::types::EncryptedFile {
            id: 1,
            access_hash: 2,
            size: 32,
            dc_id: 2,
            key_fingerprint: key.fingerprint(),
        },
        &media_doc,
    )
    .unwrap();
    let tmp_dir = tempfile::tempdir().unwrap();
    assert!(
        crate::media::scope_transfer(
            no_retry,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Transport::download_bytes(&transport, &mref, 128),
        )
        .await
        .is_err()
    );
    assert!(
        crate::media::scope_transfer(
            no_retry,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Transport::download(&transport, &mref, &tmp_dir.path().join("d.bin")),
        )
        .await
        .is_err()
    );
    let ext_doc = crate::types::DecryptedMessageMediaExternalDocument {
        id: 1,
        access_hash: 2,
        date: 1,
        mime_type: "image/webp".into(),
        size: 32,
        thumb: crate::types::PhotoSizeEmpty { r#type: "s".into() }.into(),
        dc_id: 2,
        attributes: Vec::new(),
    };
    assert!(
        crate::media::scope_transfer(
            no_retry,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Transport::download_external_document(&transport, &ext_doc, 128),
        )
        .await
        .is_err()
    );

    // SecretTransport & EstablishmentTransport offline paths.
    assert!(
        SecretTransport::send_encrypted(&transport, 7, 1, vec![1])
            .await
            .is_err()
    );
    assert!(
        SecretTransport::send_encrypted_service(&transport, 7, 1, vec![1])
            .await
            .is_err()
    );
    assert!(
        SecretTransport::discard_encryption(&transport, 7, false)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::get_dh_config(&transport, -1, 0)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::get_dh_config(&transport, 0, 0)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::request_encryption(&transport, 0, 0, 1, vec![])
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::request_encryption(&transport, 2, 3, 1, vec![1])
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::accept_encryption(&transport, 0, 0, vec![], 0)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::accept_encryption(&transport, 7, 99, vec![1], 0)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::discard_encryption(&transport, 0, false)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::discard_encryption(&transport, 7, true)
            .await
            .is_err()
    );
    let upload_meta = EncryptedFileUpload {
        id: 1,
        parts: 1,
        md5_checksum: "a".repeat(32),
        key_fingerprint: 1,
        is_big: false,
    };
    assert!(
        EstablishmentTransport::send_encrypted_file(&transport, 7, 99, 1, vec![1], upload_meta)
            .await
            .is_err()
    );
    let file_ref_early = EncryptedFileRef {
        id: 10,
        access_hash: 20,
        size: 64,
        dc_id: 2,
        key_fingerprint: 3,
    };
    assert!(
        EstablishmentTransport::send_encrypted_file_reference(
            &transport,
            7,
            99,
            1,
            vec![1],
            file_ref_early.clone()
        )
        .await
        .is_err()
    );
    assert!(
        EstablishmentTransport::upload_encrypted_bytes(&transport, vec![], 0)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::upload_encrypted_bytes(&transport, vec![0; 16], 1)
            .await
            .is_err()
    );
    assert!(
        EstablishmentTransport::download_encrypted_bytes(&transport, &file_ref_early)
            .await
            .is_err()
    );

    Transport::unregister_chat(&transport, 7);

    // establishment.rs pure helpers.
    use grammers_client::media::Downloadable;
    let file_ref = EncryptedFileRef {
        id: 10,
        access_hash: 20,
        size: 64,
        dc_id: 2,
        key_fingerprint: 3,
    };
    assert_eq!(file_ref.size(), Some(64));
    assert_eq!(file_ref.dc_id(), Some(2));
    assert!(file_ref.to_raw_input_location().is_some());
    assert!(establishment::check_file_size(0).is_err());
    assert!(establishment::check_file_size(15).is_err());
    assert_eq!(establishment::check_file_size(32).unwrap(), 32);

    assert!(
        establishment::input_upload(EncryptedFileUpload {
            id: 0,
            parts: 1,
            md5_checksum: "0".repeat(32),
            key_fingerprint: 1,
            is_big: false,
        })
        .is_err()
    );
    assert!(
        establishment::input_upload(EncryptedFileUpload {
            id: 5,
            parts: 1,
            md5_checksum: "bad".into(),
            key_fingerprint: 1,
            is_big: false,
        })
        .is_err()
    );
    assert!(
        establishment::input_upload(EncryptedFileUpload {
            id: 5,
            parts: 1,
            md5_checksum: "a".repeat(32),
            key_fingerprint: 1,
            is_big: false,
        })
        .is_ok()
    );
    assert!(
        establishment::input_upload(EncryptedFileUpload {
            id: 6,
            parts: 25,
            md5_checksum: String::new(),
            key_fingerprint: 2,
            is_big: true,
        })
        .is_ok()
    );
}

#[tokio::test]
async fn grammers_transport_default_forward_ref_and_public_api_inventory() {
    use crate::manager::{BoxFuture, SecretEvent, SecretTransport};
    struct Stub;
    impl SecretTransport for Stub {
        fn auth_identity(&self) -> &str {
            "stub"
        }
        fn send_encrypted(
            &self,
            _c: i64,
            _r: i64,
            _d: Vec<u8>,
        ) -> BoxFuture<'_, Result<(), SecretChatError>> {
            Box::pin(async { Ok(()) })
        }
        fn send_encrypted_service(
            &self,
            _c: i64,
            _r: i64,
            _d: Vec<u8>,
        ) -> BoxFuture<'_, Result<(), SecretChatError>> {
            Box::pin(async { Ok(()) })
        }
        fn discard_encryption(
            &self,
            _c: i64,
            _d: bool,
        ) -> BoxFuture<'_, Result<(), SecretChatError>> {
            Box::pin(async { Ok(()) })
        }
    }
    impl EstablishmentTransport for Stub {
        fn get_dh_config(
            &self,
            _v: i32,
            _r: i32,
        ) -> BoxFuture<'_, Result<DhConfigData, SecretChatError>> {
            Box::pin(async { Err(rejected(None, "stub")) })
        }
        fn request_encryption(
            &self,
            _u: i64,
            _a: i64,
            _r: i32,
            _g: Vec<u8>,
        ) -> BoxFuture<'_, Result<EncryptedChatWire, SecretChatError>> {
            Box::pin(async { Err(rejected(None, "stub")) })
        }
        fn accept_encryption(
            &self,
            _c: i32,
            _a: i64,
            _g: Vec<u8>,
            _f: i64,
        ) -> BoxFuture<'_, Result<EncryptedChatWire, SecretChatError>> {
            Box::pin(async { Err(rejected(None, "stub")) })
        }
        fn discard_encryption(
            &self,
            _c: i32,
            _d: bool,
        ) -> BoxFuture<'_, Result<bool, SecretChatError>> {
            Box::pin(async { Ok(true) })
        }
        fn send_encrypted_file(
            &self,
            _c: i32,
            _a: i64,
            _r: i64,
            _d: Vec<u8>,
            _f: EncryptedFileUpload,
        ) -> BoxFuture<'_, Result<i32, SecretChatError>> {
            Box::pin(async { Ok(0) })
        }
        fn upload_encrypted_bytes(
            &self,
            _b: Vec<u8>,
            _f: i32,
        ) -> BoxFuture<'_, Result<EncryptedFileUpload, SecretChatError>> {
            Box::pin(async { Err(rejected(None, "stub")) })
        }
        fn download_encrypted_bytes(
            &self,
            _f: &EncryptedFileRef,
        ) -> BoxFuture<'_, Result<Vec<u8>, SecretChatError>> {
            Box::pin(async { Err(rejected(None, "stub")) })
        }
    }
    let stub = Stub;
    let file_ref = EncryptedFileRef {
        id: 1,
        access_hash: 2,
        size: 16,
        dc_id: 2,
        key_fingerprint: 3,
    };
    assert!(
        stub.send_encrypted_file_reference(7, 2, 3, vec![], file_ref)
            .await
            .is_err()
    );
    let _ev = SecretEvent::ChatClosed {
        chat_id: 7,
        reason: "test".into(),
    };
    assert!(!crate::public_api::PUBLIC_EXPORTS.is_empty());
    assert_eq!(crate::public_api::MEDIA_KINDS.len(), 8);
    assert_eq!(crate::public_api::CAPTIONLESS_KINDS.len(), 2);
    assert_eq!(crate::public_api::PALETTE.len(), 4);
}
