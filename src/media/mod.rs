//! Secret-chat media metadata, references and same-client file transport.
mod audio;
pub(crate) mod blocking;
mod config;
mod dimensions;
mod download;
mod kind;
mod metadata;
mod mp4;
mod reference;
mod retry;
mod source;
mod stream;
#[cfg(feature = "desktop-export")]
pub(crate) mod thumb;
mod transfer;
mod upload;
mod v4;

pub(crate) use audio::apply_audio_metadata;
pub use audio::{AudioMetadata, sniff_audio_metadata, sniff_audio_metadata_reader};
pub use config::TransferConfig;
pub use config::note_transfer_progress;
pub(crate) use config::{
    TransferLimiters, capture_transfer_scope, current_transfer_config,
    current_upload_part_semaphore, scope_captured, scope_transfer_with_limiters,
};
pub use dimensions::*;
pub(crate) use download::fetch_chunk_with_retry;
pub use kind::*;
pub use metadata::*;
pub use mp4::*;
pub use reference::*;
pub(crate) use retry::invoke_part_with_retry;
pub use source::*;
pub use stream::EncryptingReader;
pub use transfer::*;
pub use v4::*;
