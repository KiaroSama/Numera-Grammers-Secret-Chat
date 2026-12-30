//! Inventory of names from the retired Python public surface.
//!
//! This is migration metadata, not Rust re-exports or a compatibility layer.
//! A string naming an item does not establish signature or behavioral parity.
//! Import real APIs from their modules and consult the current architecture guide.
//!
//! For new integrations, prefer the canonical `manager::*`, `storage::*`,
//! `custody::CustodyStorage`, and `ingress::DurableIngress` stack over the
//! compatibility `runtime_modes::*` and `storage_backend::*` wrappers.

/// Whether an actual Rust item covers the named baseline capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RustSurfaceStatus {
    /// A concrete item exists; its Rust signature and documented scope apply.
    NativeItem,
    /// A related item exists, but omits part of the baseline behavior.
    PartialCapability,
    /// The named type, event, or subsystem is not implemented in this crate.
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicExportEntry {
    pub baseline_name: &'static str,
    /// A related compiled item, or an empty string when the capability is unavailable.
    /// This field does not create a type alias or importable baseline name.
    pub native_path: &'static str,
    pub status: RustSurfaceStatus,
    pub notes: &'static str,
}

const fn entry(
    baseline_name: &'static str,
    native_path: &'static str,
    status: RustSurfaceStatus,
    notes: &'static str,
) -> PublicExportEntry {
    PublicExportEntry {
        baseline_name,
        native_path,
        status,
        notes,
    }
}

use RustSurfaceStatus::{NativeItem, PartialCapability, Unavailable};

/// Historical baseline-name inventory with explicit current implementation status.
/// Its length is not a count of implemented Rust exports or proof of feature parity.
pub const PUBLIC_EXPORTS: &[PublicExportEntry] = &[
    entry(
        "SecretChatManager",
        "numera_grammers_secret_chat::manager::SecretChatManager",
        NativeItem,
        "Caller-owned Rust manager. The persistent compatibility manager also remains available under runtime_modes.",
    ),
    entry(
        "BoundedSecretChatManager",
        "numera_grammers_secret_chat::runtime_modes::BoundedSecretChatManager",
        NativeItem,
        "Bounded custody manager with owner-bound CustodyStore, capacity-preserving pause, sweeps, and explicit safe resume.",
    ),
    entry(
        "EncryptedIngressStorage",
        "numera_grammers_secret_chat::ingress::EncryptedIngressStore",
        NativeItem,
        "AES-256-GCM encrypted ingress snapshot store with atomic replacement, empty-lockfile integrity, and stale-revision refusal.",
    ),
    entry(
        "IngressRefused",
        "numera_grammers_secret_chat::errors::SecretChatError::IngressRefused",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "DurableIngress",
        "numera_grammers_secret_chat::ingress::DurableIngressController",
        NativeItem,
        "Pre-acknowledgement capture, deduplication, contiguous applied cursor, bounded polling, and explicit durable acknowledgement.",
    ),
    entry(
        "StrongSecretChatManager",
        "numera_grammers_secret_chat::runtime_modes::StrongSecretChatManager",
        NativeItem,
        "Strong-ingress manager coupling persistent chat checkpoints with DurableIngressController contiguous cursor settlement.",
    ),
    entry(
        "IngressLimits",
        "numera_grammers_secret_chat::custody::IngressLimits",
        NativeItem,
        "Record, byte, age, batch and operation-time bounds for managed durable ingress.",
    ),
    entry(
        "IngressBatch",
        "numera_grammers_secret_chat::ingress::IngressBatch",
        NativeItem,
        "Durable receipt batch with before and after checkpoints, output and application cursor.",
    ),
    entry(
        "CustodyLimits",
        "numera_grammers_secret_chat::custody::CustodyLimits",
        NativeItem,
        "Record, byte, age, chat, frame, operation-time and task bounds.",
    ),
    entry(
        "ChatPaused",
        "numera_grammers_secret_chat::orchestration::LifecycleEvent::ChatPaused",
        NativeItem,
        "Lifecycle event for a locally paused secret chat. The managed error is Error::Paused.",
    ),
    entry(
        "PauseStatus",
        "numera_grammers_secret_chat::custody::PauseStatus",
        NativeItem,
        "Reports local pause state, resumability, reason and retained record and byte counts.",
    ),
    entry(
        "RelayDelivery",
        "numera_grammers_secret_chat::custody::RelayDelivery",
        NativeItem,
        "Retained relay delivery with chat identity, sequence number and message envelope.",
    ),
    entry(
        "TransientSecretChatManager",
        "numera_grammers_secret_chat::runtime_modes::TransientSecretChatManager",
        NativeItem,
        "RAM-only payload manager that permanently suspends active transient chats across restarts.",
    ),
    entry(
        "TransientLimits",
        "numera_grammers_secret_chat::custody::TransientLimits",
        NativeItem,
        "RAM-only retention bounds, including tasks, retries, operation time and cleanup time.",
    ),
    entry(
        "TransientRefused",
        "numera_grammers_secret_chat::error::Error",
        PartialCapability,
        "The managed API reports transient refusals through typed errors such as Capacity and Paused; there is no dedicated TransientRefused variant.",
    ),
    entry(
        "TransientCleanupIncomplete",
        "",
        Unavailable,
        "No dedicated cleanup-incomplete error. TransientLimits exposes a cleanup time budget.",
    ),
    entry(
        "ProtectedFileStorage",
        "numera_grammers_secret_chat::storage_backend::ProtectedFileStorage",
        NativeItem,
        "Account-bound encrypted file storage with atomic compare-and-swap checkpoints and strict deserialization.",
    ),
    entry(
        "SecretChat",
        "numera_grammers_secret_chat::protocol::SecretChat",
        NativeItem,
        "Live MTProto 2.0 protocol state with gap handling, PFS rekeying, TTL tracking, and validated runtime checkpoints.",
    ),
    entry(
        "ChatSnapshot",
        "numera_grammers_secret_chat::storage_backend::PersistedChatRecord",
        NativeItem,
        "Account-bound persisted chat checkpoint record with redacted Debug output and zeroized key material.",
    ),
    entry(
        "ChatState",
        "numera_grammers_secret_chat::protocol::ChatState",
        NativeItem,
        "Rust protocol state enum; use the Rust transition methods and documented invariants.",
    ),
    entry(
        "StorageBackend",
        "numera_grammers_secret_chat::storage_backend::SecretChatStore",
        NativeItem,
        "Transactional secret-chat storage trait with compare-and-swap checkpoints and transient suspension.",
    ),
    entry(
        "MemoryStorage",
        "numera_grammers_secret_chat::storage_backend::MemoryStorage",
        NativeItem,
        "In-memory account-bound SecretChatStore implementation.",
    ),
    entry(
        "FileStorage",
        "numera_grammers_secret_chat::storage_backend::FileStorage",
        NativeItem,
        "Encrypted atomic file-backed SecretChatStore with empty-lockfile guard and duplicate-key rejection.",
    ),
    entry(
        "MEDIA_KINDS",
        "numera_grammers_secret_chat::public_api::MEDIA_KINDS",
        NativeItem,
        "Eight baseline media kinds. The legacy label animation maps to the canonical Rust wire spelling gif.",
    ),
    entry(
        "CAPTIONLESS_KINDS",
        "numera_grammers_secret_chat::public_api::CAPTIONLESS_KINDS",
        NativeItem,
        "Captionless media kinds enforced by numera_grammers_secret_chat::media::SecretMediaKind::allows_caption.",
    ),
    entry(
        "SecretChatError",
        "numera_grammers_secret_chat::errors::SecretChatError",
        NativeItem,
        "Rust error enum; variants and payloads are defined in errors.rs.",
    ),
    entry(
        "ParameterRejected",
        "numera_grammers_secret_chat::errors::SecretChatError::ParameterRejected",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "ChatNotReady",
        "numera_grammers_secret_chat::errors::SecretChatError::ChatNotReady",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "ChatClosed",
        "numera_grammers_secret_chat::errors::SecretChatError::ChatClosed",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "StorageRequired",
        "numera_grammers_secret_chat::errors::SecretChatError::StorageRequired",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "LayerUnsupported",
        "numera_grammers_secret_chat::errors::SecretChatError::LayerUnsupported",
        NativeItem,
        "Rust error enum variant; capability advertisement and wrapper-layer policy are separate.",
    ),
    entry(
        "ResendUnsatisfiable",
        "numera_grammers_secret_chat::errors::SecretChatError::ResendUnsatisfiable",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "StoreCorrupt",
        "numera_grammers_secret_chat::errors::SecretChatError::StoreCorrupt",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "UnknownChat",
        "numera_grammers_secret_chat::errors::SecretChatError::UnknownChat",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "ManagerStopping",
        "numera_grammers_secret_chat::errors::SecretChatError::ManagerStopping",
        NativeItem,
        "Rust error enum variant.",
    ),
    entry(
        "SendPending",
        "numera_grammers_secret_chat::errors::SecretChatError::SendPending",
        NativeItem,
        "An in-memory retained send may be retried; this variant does not promise restart recovery.",
    ),
    entry(
        "ChatRequested",
        "numera_grammers_secret_chat::transport::EncryptedChatWire::Requested",
        NativeItem,
        "Incoming secret-chat request wire representation accepted by establishment::SecretChatEstablisher::accept_chat.",
    ),
    entry(
        "ChatReady",
        "numera_grammers_secret_chat::manager::SecretEvent::ChatReady",
        NativeItem,
        "Emitted when a secret chat is established via SecretChatEstablisher or registered as ready.",
    ),
    entry(
        "ChatClosedEvent",
        "numera_grammers_secret_chat::manager::SecretEvent::ChatClosed",
        NativeItem,
        "Rust event enum variant, not a standalone baseline event class.",
    ),
    entry(
        "MessageReceived",
        "numera_grammers_secret_chat::manager::MessageReceived",
        NativeItem,
        "A managed received-message payload, also carried by Event::MessageReceived.",
    ),
    entry(
        "MessageAcknowledged",
        "numera_grammers_secret_chat::manager::SecretEvent::MessageAcknowledged",
        NativeItem,
        "Authenticated peer acknowledgement event for retained sends; not an application settlement or read receipt.",
    ),
    entry(
        "ServiceActionReceived",
        "numera_grammers_secret_chat::manager::SecretEvent::ServiceActionReceived",
        NativeItem,
        "Rust event carrying an accepted service action; application TTL, deletion and read effects remain caller-owned.",
    ),
    entry(
        "DecryptFailed",
        "numera_grammers_secret_chat::manager::Event::DecryptFailed",
        NativeItem,
        "Managed event for a rejected incoming frame, distinct from a returned protocol error.",
    ),
    entry(
        "SendFailed",
        "numera_grammers_secret_chat::manager::Event::SendFailed",
        NativeItem,
        "Managed event for a permanent rejection of an ordinary send.",
    ),
    entry(
        "MediaReference",
        "numera_grammers_secret_chat::media::ForwardMediaReference",
        NativeItem,
        "Validated encrypted media reference enabling zero-reupload forwarding via media::build_forward_media_descriptor.",
    ),
    entry(
        "KeyVisualization",
        "numera_grammers_secret_chat::establishment::KeyPicture",
        NativeItem,
        "Structured 12x12 key picture with 64-character hex and PNG rendering via render_key_visualization_png.",
    ),
    entry(
        "key_visualization",
        "numera_grammers_secret_chat::protocol::key_visualization",
        NativeItem,
        "Callable Rust function returning the documented JSON visualization representation.",
    ),
    entry(
        "PALETTE",
        "numera_grammers_secret_chat::public_api::PALETTE",
        NativeItem,
        "Shared visualization colors, verified against the implementation.",
    ),
];

/// Baseline spelling; SecretMediaKind emits `gif` and accepts `animation` as an alias.
pub const MEDIA_KINDS: [&str; 8] = [
    "photo",
    "video",
    "document",
    "audio",
    "animation",
    "sticker",
    "video_note",
    "voice_note",
];

pub const CAPTIONLESS_KINDS: [&str; 2] = ["sticker", "video_note"];

pub const PALETTE: [(u8, u8, u8); 4] = [
    (255, 255, 255),
    (213, 230, 243),
    (45, 87, 117),
    (47, 153, 201),
];
