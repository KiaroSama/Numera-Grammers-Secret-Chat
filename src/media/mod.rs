//! Secret-chat media metadata, references and same-client file transport.
pub(crate) mod blocking;
mod config;
mod dimensions;
mod download;
mod kind;
mod metadata;
mod reference;
mod retry;
mod source;
mod stream;
#[cfg(feature = "desktop-export")]
pub(crate) mod thumb;
mod transfer;
mod upload;
mod v4;

pub use config::TransferConfig;
pub use config::note_transfer_progress;
pub(crate) use config::{current_transfer_config, scope_transfer};
pub use dimensions::*;
pub(crate) use download::fetch_chunk_with_retry;
pub use kind::*;
pub use metadata::*;
pub use reference::*;
pub(crate) use retry::invoke_part_with_retry;
pub use source::*;
pub use stream::EncryptingReader;
pub use transfer::*;
pub use v4::*;
