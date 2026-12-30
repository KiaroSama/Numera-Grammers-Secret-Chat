//! Caller-owned coordination for secret media, local history, and delivery settlement.

mod autosave;
mod custody;
#[cfg(feature = "desktop-export")]
mod export;
mod lifecycle;
mod media;

pub use autosave::AutoSaveSubscription;
pub use custody::{BoundedCustodySettlement, SettlementStatus, UnsettledObligation};
#[cfg(feature = "desktop-export")]
pub use export::{
    RichArchiveRecord, RichTextEntity, ServiceArchiveEvent, export_rich_saved_chat,
    render_rich_html,
};
pub use lifecycle::{
    BackpressurePolicy, BoundedLifecycleSubscription, LifecycleEvent, LifecyclePublishError,
};
pub use media::{MediaBudgets, MediaOrchestrator, SentEncryptedMedia};
