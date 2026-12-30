use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};

use grammers_client::Client;
use grammers_tl_types::{self as tl, functions::messages as msg, types as t};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::errors::SecretChatError;
use crate::manager::SecretTransport;

use super::*;

mod bf_adapter;
mod binding;
mod establishment;
use binding::{authorization_identity, authorization_key_snapshot, query_authorization};

#[derive(Clone)]
pub struct GrammersTransport {
    client: Client,
    core_binding: Option<Arc<CoreBinding>>,
    managed_authorization: Arc<OnceLock<Authorization>>,
    io: Arc<crate::media::blocking::IoTracker>,
    ingress: Option<(Arc<crate::ingress::DurableIngress>, bool)>,
    chats: Arc<Mutex<BTreeMap<i32, i64>>>,
    dh: Arc<Mutex<Option<CachedDh>>>,
}

struct CoreBinding {
    authorization: Authorization,
    identity: String,
    generation: String,
}

struct CachedDh {
    version: i32,
    g: i32,
    p: Vec<u8>,
}

#[derive(Clone, Eq, Zeroize, ZeroizeOnDrop)]
struct Authorization {
    user_id: i64,
    key_tag: [u8; 32],
    dc_id: i32,
}

impl PartialEq for Authorization {
    fn eq(&self, other: &Self) -> bool {
        self.user_id == other.user_id
            && self.dc_id == other.dc_id
            && bool::from(self.key_tag.ct_eq(&other.key_tag))
    }
}

pub(super) fn same_key_snapshot(left: (i32, [u8; 32]), right: (i32, [u8; 32])) -> bool {
    left.0 == right.0 && bool::from(left.1.ct_eq(&right.1))
}

impl GrammersTransport {
    /// Bind an already authorized client; the caller continues to own its update stream.
    pub async fn connect(client: Client, generation: &str) -> Result<Self, SecretChatError> {
        if generation.trim().is_empty() || generation.len() > 128 {
            return Err(rejected(None, "invalid transport generation"));
        }
        let authorization = query_authorization(&client).await?;
        let identity = authorization_identity(&authorization, generation);
        let mut transport = Self::new(client);
        transport.core_binding = Some(Arc::new(CoreBinding {
            authorization,
            identity,
            generation: generation.to_owned(),
        }));
        Ok(transport)
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Confirm that the supplied client still belongs to the original account, device and DC.
    pub async fn verified_binding_id(&self) -> Result<&str, SecretChatError> {
        let binding = self.core_binding()?;
        self.require_current_key()?;
        if query_authorization(&self.client).await? != binding.authorization {
            return Err(rejected(None, "caller authorization binding changed"));
        }
        Ok(&binding.identity)
    }

    /// Register the access hash when restoring a chat or handling a caller-owned update.
    pub fn register_chat(&self, chat_id: i32, access_hash: i64) -> Result<(), SecretChatError> {
        wire_id(i64::from(chat_id))?;
        let mut chats = self.chats.lock().map_err(|_| cache_error())?;
        if *chats.entry(chat_id).or_insert(access_hash) != access_hash {
            return Err(rejected(
                Some(i64::from(chat_id)),
                "secret-chat access hash changed",
            ));
        }
        Ok(())
    }

    /// Remove a cached access hash after a chat ends.
    pub fn unregister_chat(&self, chat_id: i32) -> bool {
        self.chats
            .lock()
            .is_ok_and(|mut chats| chats.remove(&chat_id).is_some())
    }

    pub async fn set_encrypted_typing(
        &self,
        chat_id: i32,
        access_hash: i64,
        typing: bool,
    ) -> Result<bool, SecretChatError> {
        let peer = peer(chat_id, access_hash);
        self.bound(&msg::SetEncryptedTyping { peer, typing }).await
    }

    pub async fn read_encrypted_history(
        &self,
        chat_id: i32,
        access_hash: i64,
        max_date: i32,
    ) -> Result<bool, SecretChatError> {
        let peer = peer(chat_id, access_hash);
        self.bound(&msg::ReadEncryptedHistory { peer, max_date })
            .await
    }

    pub fn adapt_update(update: &tl::enums::Update) -> Option<IncomingWireUpdate> {
        use tl::enums::{EncryptedMessage, Update};
        let (chat_id, date, bytes, file) = match update {
            Update::Encryption(update) => {
                return Some(IncomingWireUpdate::ChatUpdate((&update.chat).into()));
            }
            Update::NewEncryptedMessage(update) => match &update.message {
                EncryptedMessage::Message(msg) => {
                    (msg.chat_id, msg.date, &msg.bytes, from_file(&msg.file))
                }
                EncryptedMessage::Service(msg) => (msg.chat_id, msg.date, &msg.bytes, None),
            },
            _ => return None,
        };
        Some(IncomingWireUpdate::NewEncryptedMessage {
            chat_id,
            date,
            bytes: bytes.clone(),
            file,
        })
    }

    fn registered_peer(
        &self,
        chat_id: i64,
    ) -> Result<tl::enums::InputEncryptedChat, SecretChatError> {
        let id = wire_id(chat_id)?;
        let chats = self.chats.lock().map_err(|_| cache_error())?;
        let hash = chats
            .get(&id)
            .ok_or(SecretChatError::UnknownChat { chat_id })?;
        Ok(peer(id, *hash))
    }

    async fn bound<R: tl::RemoteCall>(&self, request: &R) -> Result<R::Return, SecretChatError> {
        self.verified_binding_id().await?;
        self.invoke(request).await
    }

    async fn invoke<R: tl::RemoteCall>(&self, request: &R) -> Result<R::Return, SecretChatError> {
        self.with_current_key(self.client.invoke(request), "Telegram RPC failed")
            .await
    }

    async fn with_current_key<R>(
        &self,
        operation: impl Future<Output = Result<R, grammers_mtsender::InvocationError>>,
        failure: &'static str,
    ) -> Result<R, SecretChatError> {
        self.require_current_key()?;
        let result = operation.await;
        self.require_current_key()?;
        result.map_err(|_| rejected(None, failure))
    }

    fn core_binding(&self) -> Result<&CoreBinding, SecretChatError> {
        self.core_binding
            .as_deref()
            .ok_or_else(|| rejected(None, "core transport requires GrammersTransport::connect"))
    }

    fn require_current_key(&self) -> Result<(), SecretChatError> {
        let authorization = &self.core_binding()?.authorization;
        if !same_key_snapshot(
            authorization_key_snapshot(&self.client)?,
            (authorization.dc_id, authorization.key_tag),
        ) {
            return Err(rejected(None, "caller authorization binding changed"));
        }
        Ok(())
    }
}

impl SecretTransport for GrammersTransport {
    fn auth_identity(&self) -> &str {
        self.core_binding
            .as_deref()
            .map_or("", |binding| binding.identity.as_str())
    }

    fn send_encrypted(&self, chat_id: i64, random_id: i64, data: Vec<u8>) -> Rpc<'_, ()> {
        Box::pin(async move {
            let peer = self.registered_peer(chat_id)?;
            let sent = self
                .bound(&msg::SendEncrypted {
                    silent: false,
                    peer,
                    random_id,
                    data,
                })
                .await?;
            confirm_message(sent, chat_id)
        })
    }

    fn send_encrypted_service(&self, chat_id: i64, random_id: i64, data: Vec<u8>) -> Rpc<'_, ()> {
        Box::pin(async move {
            let peer = self.registered_peer(chat_id)?;
            let sent = self
                .bound(&msg::SendEncryptedService {
                    peer,
                    random_id,
                    data,
                })
                .await?;
            confirm_message(sent, chat_id)
        })
    }

    fn discard_encryption(&self, chat_id: i64, delete_history: bool) -> Rpc<'_, ()> {
        Box::pin(async move {
            if EstablishmentTransport::discard_encryption(self, wire_id(chat_id)?, delete_history)
                .await?
            {
                Ok(())
            } else {
                Err(rejected(
                    Some(chat_id),
                    "server did not discard the secret chat",
                ))
            }
        })
    }
}

impl From<&tl::enums::EncryptedChat> for EncryptedChatWire {
    fn from(chat: &tl::enums::EncryptedChat) -> Self {
        use tl::enums::EncryptedChat as Tl;
        match chat {
            Tl::Waiting(c) => Self::Waiting {
                chat_id: c.id,
                access_hash: c.access_hash,
                admin_id: c.admin_id,
                participant_id: c.participant_id,
                date: c.date,
            },
            Tl::Requested(c) => Self::Requested {
                chat_id: c.id,
                access_hash: c.access_hash,
                admin_id: c.admin_id,
                participant_id: c.participant_id,
                g_a: c.g_a.clone(),
                date: c.date,
            },
            Tl::Chat(c) => Self::Active {
                chat_id: c.id,
                access_hash: c.access_hash,
                admin_id: c.admin_id,
                participant_id: c.participant_id,
                g_a_or_b: c.g_a_or_b.clone(),
                key_fingerprint: c.key_fingerprint,
                date: c.date,
            },
            Tl::Discarded(c) => Self::Discarded {
                chat_id: c.id,
                history_deleted: c.history_deleted,
            },
            Tl::Empty(c) => Self::Empty { chat_id: c.id },
        }
    }
}

fn from_file(file: &tl::enums::EncryptedFile) -> Option<EncryptedFileRef> {
    let tl::enums::EncryptedFile::File(f) = file else {
        return None;
    };
    Some(EncryptedFileRef {
        id: f.id,
        access_hash: f.access_hash,
        size: f.size,
        dc_id: f.dc_id,
        key_fingerprint: f.key_fingerprint,
    })
}

fn peer(chat_id: i32, access_hash: i64) -> tl::enums::InputEncryptedChat {
    t::InputEncryptedChat {
        chat_id,
        access_hash,
    }
    .into()
}

fn wire_id(chat_id: i64) -> Result<i32, SecretChatError> {
    i32::try_from(chat_id)
        .ok()
        .filter(|id| *id != 0)
        .ok_or_else(|| rejected(Some(chat_id), "invalid Telegram secret chat ID"))
}

fn confirm_message(
    reply: tl::enums::messages::SentEncryptedMessage,
    chat_id: i64,
) -> Result<(), SecretChatError> {
    if matches!(reply, tl::enums::messages::SentEncryptedMessage::Message(_)) {
        Ok(())
    } else {
        Err(rejected(
            Some(chat_id),
            "server returned an unexpected encrypted send result",
        ))
    }
}

fn cache_error() -> SecretChatError {
    rejected(None, "transport cache unavailable")
}

pub(crate) fn compute_v2_authorization_identity(
    user_id: i64,
    key_tag: [u8; 32],
    dc_id: i32,
    generation: &str,
) -> String {
    binding::authorization_identity(
        &Authorization {
            user_id,
            key_tag,
            dc_id,
        },
        generation,
    )
}

pub(crate) fn rejected(chat_id: Option<i64>, reason: &'static str) -> SecretChatError {
    SecretChatError::ParameterRejected {
        chat_id,
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod eviction_tests {
    use super::*;
    use grammers_session::storages::MemorySession;

    #[tokio::test]
    async fn grammers_transport_unregister_chat_removes_cached_entry() -> Result<(), SecretChatError>
    {
        let pool = grammers_mtsender::SenderPool::new(Arc::new(MemorySession::default()), 123);
        let transport = GrammersTransport::new(Client::new(pool.handle.clone()));
        for id in 1..=50 {
            transport.register_chat(id, i64::from(id))?;
            assert!(transport.registered_peer(i64::from(id)).is_ok());
            assert!(transport.unregister_chat(id));
            assert!(!transport.unregister_chat(id));
            assert!(matches!(
                transport.registered_peer(i64::from(id)),
                Err(SecretChatError::UnknownChat { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn same_key_snapshot_requires_matching_dc_and_tag() {
        let tag = [0x5a; 32];
        let mut flipped = tag;
        flipped[0] ^= 0x01;
        assert!(same_key_snapshot((2, tag), (2, tag)));
        assert!(!same_key_snapshot((2, tag), (4, tag)));
        assert!(!same_key_snapshot((2, tag), (2, flipped)));
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod extra_tests;
