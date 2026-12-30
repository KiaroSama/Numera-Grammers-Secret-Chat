#![allow(deprecated)]
use std::collections::BTreeSet;

use numera_grammers_secret_chat::public_api::{PUBLIC_EXPORTS, RustSurfaceStatus};

const BASELINE_EXPORTS: [&str; 48] = [
    "SecretChatManager",
    "BoundedSecretChatManager",
    "EncryptedIngressStorage",
    "IngressRefused",
    "DurableIngress",
    "StrongSecretChatManager",
    "IngressLimits",
    "IngressBatch",
    "CustodyLimits",
    "ChatPaused",
    "PauseStatus",
    "RelayDelivery",
    "TransientSecretChatManager",
    "TransientLimits",
    "TransientRefused",
    "TransientCleanupIncomplete",
    "ProtectedFileStorage",
    "SecretChat",
    "ChatSnapshot",
    "ChatState",
    "StorageBackend",
    "MemoryStorage",
    "FileStorage",
    "MEDIA_KINDS",
    "CAPTIONLESS_KINDS",
    "SecretChatError",
    "ParameterRejected",
    "ChatNotReady",
    "ChatClosed",
    "StorageRequired",
    "LayerUnsupported",
    "ResendUnsatisfiable",
    "StoreCorrupt",
    "UnknownChat",
    "ManagerStopping",
    "SendPending",
    "ChatRequested",
    "ChatReady",
    "ChatClosedEvent",
    "MessageReceived",
    "MessageAcknowledged",
    "ServiceActionReceived",
    "DecryptFailed",
    "SendFailed",
    "MediaReference",
    "KeyVisualization",
    "key_visualization",
    "PALETTE",
];

#[test]
fn baseline_name_inventory_is_complete_without_claiming_native_parity() {
    assert_eq!(PUBLIC_EXPORTS.len(), 48);
    let expected: BTreeSet<&str> = BASELINE_EXPORTS.into_iter().collect();
    let actual: BTreeSet<&str> = PUBLIC_EXPORTS.iter().map(|e| e.baseline_name).collect();
    assert_eq!(actual, expected);

    for entry in PUBLIC_EXPORTS {
        assert!(
            !entry.notes.is_empty(),
            "missing scope for {}",
            entry.baseline_name
        );
        match entry.status {
            RustSurfaceStatus::Unavailable => assert!(entry.native_path.is_empty()),
            RustSurfaceStatus::NativeItem | RustSurfaceStatus::PartialCapability => {
                assert!(
                    entry
                        .native_path
                        .starts_with("numera_grammers_secret_chat::")
                );
            }
        }
    }
}

#[test]
fn restored_manager_storage_media_and_establishment_capabilities_are_native() {
    for name in [
        "SecretChatManager",
        "BoundedSecretChatManager",
        "StrongSecretChatManager",
        "TransientSecretChatManager",
        "EncryptedIngressStorage",
        "DurableIngress",
        "ProtectedFileStorage",
        "StorageBackend",
        "MemoryStorage",
        "FileStorage",
        "MediaReference",
        "ChatSnapshot",
        "KeyVisualization",
        "ChatRequested",
        "ChatReady",
        "SecretChat",
        "IngressLimits",
        "IngressBatch",
        "CustodyLimits",
        "ChatPaused",
        "PauseStatus",
        "RelayDelivery",
        "TransientLimits",
        "DecryptFailed",
        "SendFailed",
    ] {
        let entry = PUBLIC_EXPORTS
            .iter()
            .find(|entry| entry.baseline_name == name)
            .unwrap();
        assert_eq!(entry.status, RustSurfaceStatus::NativeItem, "{name}");
        assert!(
            entry
                .native_path
                .starts_with("numera_grammers_secret_chat::"),
            "{name} must map to a concrete native Rust path"
        );
    }
}

#[test]
fn concrete_native_items_are_checked_by_the_compiler() {
    use numera_grammers_secret_chat::autosave::AutoSaveStore;
    use numera_grammers_secret_chat::custody::{
        CustodyBackend, CustodyMode, CustodyRecord, StoreCustodyLimits,
    };
    use numera_grammers_secret_chat::errors::SecretChatError;
    use numera_grammers_secret_chat::establishment::{KeyPicture, render_key_visualization_png};
    use numera_grammers_secret_chat::export_archive::{
        ExportFormat, ExportOptions, export_saved_chat,
    };
    use numera_grammers_secret_chat::ingress::{CommitReplayStatus, IngressLimits, IngressOrigin};
    use numera_grammers_secret_chat::media::{ForwardMediaReference, SecretMediaKind};
    use numera_grammers_secret_chat::protocol::{ChatRole, SecretChat, key_visualization};
    use numera_grammers_secret_chat::storage_backend::{
        FileStorage, MemoryStorage, PersistedChatRecord, ProtectedFileStorage, SecretChatStore,
    };
    use numera_grammers_secret_chat::transport::{EncryptedChatWire, GrammersTransport};

    let _: Option<AutoSaveStore> = None;
    let _: Option<KeyPicture> = None;
    let _: Option<ExportFormat> = None;
    let _: Option<ExportOptions> = None;
    let _: Option<ForwardMediaReference> = None;
    let _: Option<SecretMediaKind> = None;
    let _: Option<FileStorage> = None;
    let _: Option<MemoryStorage> = None;
    let _: Option<PersistedChatRecord> = None;
    let _: Option<ProtectedFileStorage> = None;
    let _: Option<EncryptedChatWire> = None;
    let _: Option<GrammersTransport> = None;
    let _ = render_key_visualization_png;
    let _ = export_saved_chat;
    fn assert_store<S: SecretChatStore>() {}
    assert_store::<MemoryStorage>();
    assert_store::<FileStorage>();
    assert_store::<ProtectedFileStorage>();

    let record = CustodyRecord::new(
        7,
        "owner",
        CustodyMode::Bounded,
        CustodyBackend::EncryptedFile,
        StoreCustodyLimits::default(),
    );
    let chat = SecretChat::new(7, 8, 9, "owner", ChatRole::Initiator);
    assert_eq!(record.chat_id(), chat.chat_id());
    assert!(IngressLimits::default().max_pending_records > 0);
    let _: Option<numera_grammers_secret_chat::custody::CustodyStore> = None;
    let _: Option<numera_grammers_secret_chat::ingress::EncryptedIngressStore> = None;
    let _: Option<numera_grammers_secret_chat::ingress::DurableIngressController> = None;
    let _: Option<numera_grammers_secret_chat::manager::SecretEvent> = None;
    let _: fn(&[u8]) -> Result<serde_json::Value, SecretChatError> = key_visualization;
    assert_ne!(
        CommitReplayStatus::Committed,
        CommitReplayStatus::DuplicateIgnored
    );
    assert_ne!(IngressOrigin::LiveSocket, IngressOrigin::DifferenceRecovery);
}
