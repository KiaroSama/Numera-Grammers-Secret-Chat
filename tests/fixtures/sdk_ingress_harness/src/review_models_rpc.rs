use numera_grammers_secret_chat::{
    grammers_mtsender::InvocationError,
    grammers_session::types::PeerRef,
    grammers_tl_types::{self as tl, Identifiable, Serializable},
};

use super::super::super::decode;
use super::super::{service, user};
use super::ea3;

#[derive(Default)]
pub(super) struct Model {
    pub(super) calls: Vec<(i32, u32)>,
    pub(super) history: usize,
    pub(super) reverse_history: bool,
    pub(super) fail_history: bool,
    pub(super) history_offsets: Vec<(i32, i32, i32)>,
    pub(super) global: Vec<(i32, i32)>,
    pub(super) missing_forward: bool,
    pub(super) unsupported_send: u8,
    pub(super) channel_full: bool,
    pub(super) channel_offsets: Vec<i32>,
    pub(super) forbidden: Option<bool>,
    pub(super) role: u8,
    pub(super) admin_flags: Vec<(bool, String)>,
    pub(super) banned_flags: Vec<(bool, i32)>,
    pub(super) expected_reply: Option<i32>,
    pub(super) rich_edits: usize,
}
fn messages(list: Vec<tl::enums::Message>) -> Vec<u8> {
    tl::enums::messages::Messages::Messages(tl::types::messages::Messages {
        messages: list,
        topics: vec![],
        chats: vec![],
        users: vec![user(123, 0, Some(1))],
    })
    .to_bytes()
}
fn combined(randoms: &[i64]) -> Vec<u8> {
    let updates = randoms
        .iter()
        .enumerate()
        .flat_map(|(index, random)| {
            let id = 100 + index as i32;
            [
                tl::types::UpdateMessageId {
                    id,
                    random_id: *random,
                }
                .into(),
                tl::types::UpdateNewMessage {
                    message: service(id, 123),
                    pts: 1,
                    pts_count: 1,
                }
                .into(),
            ]
        })
        .collect();
    tl::enums::Updates::Combined(tl::types::UpdatesCombined {
        updates,
        users: vec![user(123, 0, Some(1))],
        chats: vec![],
        date: 123,
        seq_start: 1,
        seq: 1,
    })
    .to_bytes()
}
fn raw_message() -> tl::enums::Message {
    let mut bytes = tl::types::Message::CONSTRUCTOR_ID.to_le_bytes().to_vec();
    bytes.extend([0; 8]);
    bytes.extend(1i32.to_le_bytes());
    bytes.extend(tl::enums::Peer::User(tl::types::PeerUser { user_id: 123 }).to_bytes());
    bytes.extend(123i32.to_le_bytes());
    bytes.extend("<b>x</b> **x**".to_owned().to_bytes());
    decode(&bytes)
}
fn service_reply() -> tl::enums::Message {
    let tl::enums::Message::Service(mut service) = service(2, 123) else {
        unreachable!()
    };
    let mut header = tl::types::MessageReplyHeader::CONSTRUCTOR_ID
        .to_le_bytes()
        .to_vec();
    header.extend((1u32 << 4).to_le_bytes());
    header.extend(42i32.to_le_bytes());
    service.reply_to = Some(decode(&header));
    service.into()
}
fn rights<T: tl::Deserializable>(id: u32, flags: u32, tail: &[u8]) -> T {
    let mut bytes = id.to_le_bytes().to_vec();
    bytes.extend(flags.to_le_bytes());
    bytes.extend(tail);
    decode(&bytes)
}
impl Model {
    pub(super) fn invoke(&mut self, dc: i32, body: Vec<u8>) -> Result<Vec<u8>, InvocationError> {
        let id = u32::from_le_bytes(body[..4].try_into().unwrap());
        self.calls.push((dc, id));
        Ok(match id {
            id if id == tl::functions::users::GetUsers::CONSTRUCTOR_ID => {
                vec![user(123, 0, Some(1))].to_bytes()
            }
            id if id == tl::functions::messages::GetMessages::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::GetMessages = decode(&body[4..]);
                let reply = request.id.iter().any(|id| {
                    matches!(
                        id,
                        tl::enums::InputMessage::ReplyTo(_)
                            | tl::enums::InputMessage::Id(tl::types::InputMessageId { id: 42 })
                    )
                });
                if reply {
                    messages(vec![service(42, 123)])
                } else {
                    messages(vec![raw_message(), service_reply()])
                }
            }
            id if id == tl::functions::messages::GetHistory::CONSTRUCTOR_ID => {
                self.history += 1;
                let request: tl::functions::messages::GetHistory = decode(&body[4..]);
                if self.reverse_history {
                    self.history_offsets.push((
                        request.offset_id,
                        request.add_offset,
                        request.min_id,
                    ));
                    if std::mem::take(&mut self.fail_history) {
                        return Err(InvocationError::Dropped("public fixture history failure"));
                    }
                    return Ok(messages(if request.offset_id == 1 && request.min_id == 0 {
                        vec![service(1, 123)]
                    } else {
                        vec![]
                    }));
                }
                messages(vec![service(1, 123)])
            }
            id if id == tl::functions::messages::SearchGlobal::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::SearchGlobal = decode(&body[4..]);
                self.global.push((request.offset_rate, request.offset_id));
                if request.offset_id == 0 {
                    tl::enums::messages::Messages::Slice(tl::types::messages::MessagesSlice {
                        inexact: false,
                        count: 2,
                        next_rate: Some(9),
                        offset_id_offset: None,
                        search_flood: None,
                        messages: vec![service(1, 123)],
                        topics: vec![],
                        chats: vec![],
                        users: vec![user(123, 1 << 20, None)],
                    })
                    .to_bytes()
                } else {
                    assert_eq!((request.offset_rate, request.offset_id), (9, 1));
                    assert!(
                        matches!(request.offset_peer,tl::enums::InputPeer::User(peer) if peer.user_id==123)
                    );
                    messages(vec![service(2, 123)])
                }
            }
            id if id == tl::functions::messages::Search::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::Search = decode(&body[4..]);
                assert!(matches!(
                    request.filter,
                    tl::enums::MessagesFilter::InputMessagesFilterPinned
                ));
                let peer = PeerRef::from(request.peer).id.bare_id_unchecked();
                messages(vec![service(7, peer)])
            }
            id if id == tl::functions::messages::SendMessage::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::SendMessage = decode(&body[4..]);
                if let Some(response) = ea3::unmapped_response(self.unsupported_send) {
                    response
                } else {
                    combined(&[request.random_id])
                }
            }
            id if id == tl::functions::messages::SendMedia::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::SendMedia = decode(&body[4..]);
                ea3::unmapped_response(self.unsupported_send)
                    .unwrap_or_else(|| combined(&[request.random_id]))
            }
            id if id == tl::functions::messages::SendMultiMedia::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::SendMultiMedia = decode(&body[4..]);
                if let Some(expected) = self.expected_reply {
                    assert!(
                        matches!(request.reply_to,Some(tl::enums::InputReplyTo::Message(reply)) if reply.reply_to_msg_id==expected)
                    );
                }
                if let Some(response) = ea3::unmapped_response(self.unsupported_send) {
                    return Ok(response);
                }
                combined(
                    &request
                        .multi_media
                        .iter()
                        .map(|media| {
                            let tl::enums::InputSingleMedia::Media(media) = media;
                            media.random_id
                        })
                        .collect::<Vec<_>>(),
                )
            }
            id if id == tl::functions::messages::ForwardMessages::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::ForwardMessages = decode(&body[4..]);
                if let Some(response) = ea3::unmapped_response(self.unsupported_send) {
                    return Ok(response);
                }
                combined(if self.missing_forward {
                    &[]
                } else {
                    &request.random_id
                })
            }
            id if id == tl::functions::messages::EditMessage::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::EditMessage = decode(&body[4..]);
                assert!(
                    matches!(request.rich_message,Some(tl::enums::InputRichMessage::Html(html)) if html.html=="<b>rich</b>")
                );
                self.rich_edits += 1;
                combined(&[])
            }
            id if id == tl::functions::auth::ExportAuthorization::CONSTRUCTOR_ID => {
                let mut bytes = tl::types::auth::ExportedAuthorization::CONSTRUCTOR_ID
                    .to_le_bytes()
                    .to_vec();
                bytes.extend(
                    tl::types::auth::ExportedAuthorization {
                        id: 1,
                        bytes: vec![1],
                    }
                    .to_bytes(),
                );
                bytes
            }
            id if id == tl::functions::auth::ImportAuthorization::CONSTRUCTOR_ID => {
                let mut bytes = tl::types::auth::Authorization::CONSTRUCTOR_ID
                    .to_le_bytes()
                    .to_vec();
                bytes.extend(0u32.to_le_bytes());
                bytes.extend(user(123, 0, Some(1)).to_bytes());
                bytes
            }
            id if id == tl::functions::messages::SetBotCallbackAnswer::CONSTRUCTOR_ID => {
                true.to_bytes()
            }
            id if id == tl::functions::messages::EditInlineBotMessage::CONSTRUCTOR_ID => {
                assert_eq!(dc, 4, "inline message must route to its own DC");
                true.to_bytes()
            }
            id if id == tl::functions::messages::GetFullChat::CONSTRUCTOR_ID => {
                let participant = tl::types::ChatParticipantAdmin {
                    user_id: 123,
                    inviter_id: 123,
                    date: 0,
                    rank: None,
                };
                let participants = match self.forbidden {
                    Some(own) => tl::types::ChatParticipantsForbidden {
                        chat_id: 10,
                        self_participant: own.then(|| participant.clone().into()),
                    }
                    .into(),
                    None => tl::types::ChatParticipants {
                        chat_id: 10,
                        participants: if self.role == 0 {
                            vec![participant.into()]
                        } else {
                            vec![]
                        },
                        version: 1,
                    }
                    .into(),
                };
                let mut full = tl::types::ChatFull::CONSTRUCTOR_ID.to_le_bytes().to_vec();
                full.extend(0u32.to_le_bytes());
                full.extend(10i64.to_le_bytes());
                full.extend(String::new().to_bytes());
                full.extend(tl::enums::ChatParticipants::to_bytes(&participants));
                full.extend(tl::types::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
                full.extend(0u32.to_le_bytes());
                tl::enums::messages::ChatFull::Full(tl::types::messages::ChatFull {
                    full_chat: decode(&full),
                    chats: vec![],
                    users: vec![user(123, 0, Some(1))],
                })
                .to_bytes()
            }
            id if id == tl::functions::channels::GetParticipants::CONSTRUCTOR_ID => {
                let request = decode(&body[4..]);
                ea3::channel_page(self, request)
            }
            id if id == tl::functions::channels::GetParticipant::CONSTRUCTOR_ID => {
                let participant = match self.role {
                    0 => tl::types::ChannelParticipantAdmin {
                        can_edit: false,
                        is_self: false,
                        user_id: 123,
                        inviter_id: None,
                        promoted_by: 123,
                        date: 0,
                        admin_rights: rights(tl::types::ChatAdminRights::CONSTRUCTOR_ID, 1, &[]),
                        rank: Some("old rank".into()),
                    }
                    .into(),
                    2 => tl::types::ChannelParticipantBanned {
                        left: false,
                        peer: tl::types::PeerUser { user_id: 123 }.into(),
                        kicked_by: 123,
                        date: 0,
                        banned_rights: rights(
                            tl::types::ChatBannedRights::CONSTRUCTOR_ID,
                            2,
                            &0i32.to_le_bytes(),
                        ),
                        rank: None,
                    }
                    .into(),
                    _ => tl::types::ChannelParticipant {
                        user_id: 123,
                        date: 0,
                        subscription_until_date: None,
                        rank: None,
                    }
                    .into(),
                };
                tl::enums::channels::ChannelParticipant::Participant(
                    tl::types::channels::ChannelParticipant {
                        participant,
                        chats: vec![],
                        users: vec![user(123, 0, Some(1))],
                    },
                )
                .to_bytes()
            }
            id if id == tl::functions::channels::EditAdmin::CONSTRUCTOR_ID => {
                let request: tl::functions::channels::EditAdmin = decode(&body[4..]);
                let tl::enums::ChatAdminRights::Rights(rights) = request.admin_rights;
                self.admin_flags
                    .push((rights.change_info, request.rank.unwrap_or_default()));
                combined(&[])
            }
            id if id == tl::functions::messages::EditChatAdmin::CONSTRUCTOR_ID => {
                let request: tl::functions::messages::EditChatAdmin = decode(&body[4..]);
                self.admin_flags.push((request.is_admin, String::new()));
                true.to_bytes()
            }
            id if id == tl::functions::channels::EditBanned::CONSTRUCTOR_ID => {
                let request: tl::functions::channels::EditBanned = decode(&body[4..]);
                let tl::enums::ChatBannedRights::Rights(rights) = request.banned_rights;
                self.banned_flags
                    .push((rights.send_messages, rights.until_date));
                combined(&[])
            }
            _ => panic!("unexpected review-model RPC {id:x}"),
        })
    }
}
