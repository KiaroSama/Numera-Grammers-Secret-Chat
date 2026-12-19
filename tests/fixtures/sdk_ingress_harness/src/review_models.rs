//! Actual SDK page cancellation, message and participant-builder regressions.
use numera_grammers_secret_chat::{
    grammers_client::{
        Client,
        media::InputMedia,
        message::{InputMessage, InputRichMessage},
        peer::PeerMap,
        update::Update,
    },
    grammers_mtsender::{InvocationError, SenderPool},
    grammers_session::{
        BoxFuture, Session, SessionData,
        storages::MemorySession,
        types::{DcOption, PeerAuth, PeerId, PeerInfo, PeerRef, UpdateState, UpdatesState},
        updates::State,
    },
    grammers_tl_types::{self as tl, Serializable},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
#[path = "review_pages_ea3.rs"]
mod ea3;

#[path = "review_models_rpc.rs"]
mod rpc;
use rpc::Model;

struct PausingSession {
    inner: MemorySession,
    cache: AtomicBool,
    peer: AtomicBool,
    fail_peer: AtomicBool,
    entered: Notify,
}
impl Session for PausingSession {
    type Error = std::io::Error;
    fn home_dc_id(&self) -> Result<i32, Self::Error> {
        Ok(self.inner.home_dc_id().unwrap())
    }
    fn dc_option(&self, dc: i32) -> Result<Option<DcOption>, Self::Error> {
        Ok(self.inner.dc_option(dc).unwrap())
    }
    fn set_home_dc_id(&self, dc: i32) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            self.inner.set_home_dc_id(dc).await.unwrap();
            Ok(())
        })
    }
    fn set_dc_option(&self, dc: &DcOption) -> BoxFuture<'_, Result<(), Self::Error>> {
        let dc = dc.clone();
        Box::pin(async move {
            self.inner.set_dc_option(&dc).await.unwrap();
            Ok(())
        })
    }
    fn peer(&self, id: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Self::Error>> {
        Box::pin(async move { Ok(self.inner.peer(id).await.unwrap()) })
    }
    fn peer_ref(&self, id: PeerId) -> BoxFuture<'_, Result<Option<PeerRef>, Self::Error>> {
        Box::pin(async move {
            if self.peer.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                std::future::pending::<()>().await;
            }
            if self.fail_peer.swap(false, Ordering::SeqCst) {
                return Err(std::io::Error::other("public fixture peer lookup failure"));
            }
            Ok(self.inner.peer_ref(id).await.unwrap())
        })
    }
    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            self.inner.cache_peer(peer).await.unwrap();
            Ok(())
        })
    }
    fn cache_peers(&self, peers: Vec<PeerInfo>) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            if self.cache.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                std::future::pending::<()>().await;
            }
            self.inner.cache_peers(peers).await.unwrap();
            Ok(())
        })
    }
    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Self::Error>> {
        Box::pin(async move { Ok(self.inner.updates_state().await.unwrap()) })
    }
    fn set_update_state(&self, state: UpdateState) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            self.inner.set_update_state(state).await.unwrap();
            Ok(())
        })
    }
}
pub async fn run(state: State, peers: PeerMap) {
    let mut data = SessionData {
        home_dc: 2,
        ..Default::default()
    };
    data.dc_options.get_mut(&2).unwrap().auth_key = Some([7; 256]);
    data.dc_options.get_mut(&4).unwrap().auth_key = Some([8; 256]);
    let session = Arc::new(PausingSession {
        inner: MemorySession::from(data),
        cache: AtomicBool::new(false),
        peer: AtomicBool::new(false),
        fail_peer: AtomicBool::new(false),
        entered: Notify::new(),
    });
    session
        .cache_peer(PeerInfo::User {
            id: 123,
            auth: Some(PeerAuth::from_hash(1)),
            bot: None,
            is_self: None,
        })
        .await
        .unwrap();
    let pool = SenderPool::new(session.clone(), 123);
    let handle = pool.handle.clone();
    let client = Client::new(handle.clone());
    let model = Arc::new(Mutex::new(Model::default()));
    let remote = model.clone();
    let runner = tokio::spawn(pool.runner.run_offline_fixture(move |dc, body| {
        let remote = remote.clone();
        async move { remote.lock().unwrap().invoke(dc, body) }
    }));
    let peer = PeerRef {
        id: PeerId::user_unchecked(123),
        auth: PeerAuth::from_hash(1),
    };
    Box::pin(pagination_checks(
        client.clone(),
        session.clone(),
        model.clone(),
        peer,
    ))
    .await;
    Box::pin(ea3::participants(
        client.clone(),
        session,
        model.clone(),
        peer,
    ))
    .await;
    Box::pin(message_checks(
        client.clone(),
        model.clone(),
        peer,
        state,
        peers,
    ))
    .await;
    Box::pin(participant_checks(client, model, peer)).await;
    handle.quit();
    runner.await.unwrap();
}

async fn pagination_checks(
    client: Client,
    session: Arc<PausingSession>,
    model: Arc<Mutex<Model>>,
    peer: PeerRef,
) {
    let mut iter = client.iter_messages(peer);
    session.cache.store(true, Ordering::SeqCst);
    tokio::select! { result=iter.next()=>panic!("final page did not suspend: {result:?}"), _=session.entered.notified()=>{} }
    assert_eq!(iter.next().await.unwrap().unwrap().id(), 1);
    assert!(iter.next().await.unwrap().is_none());
    assert_eq!(model.lock().unwrap().history, 2);
    for fail in [false, true] {
        model.lock().unwrap().reverse_history = true;
        model.lock().unwrap().history_offsets.clear();
        let mut iter = client.iter_messages(peer).reverse(true);
        if fail {
            model.lock().unwrap().fail_history = true;
            assert!(iter.next().await.is_err());
        } else {
            session.cache.store(true, Ordering::SeqCst);
            tokio::select! {
                result = iter.next() => panic!("reverse initial page did not suspend: {result:?}"),
                _ = session.entered.notified() => {}
            }
        }
        assert_eq!(
            iter.next().await.unwrap().unwrap().id(),
            1,
            "initial reverse page lost message 1 on retry"
        );
        assert!(iter.next().await.unwrap().is_none());
        assert_eq!(
            model.lock().unwrap().history_offsets,
            [(1, -99, 0), (1, -99, 0)]
        );
    }
    model.lock().unwrap().reverse_history = false;
    for fail in [false, true] {
        let mut iter = client.search_all_messages();
        if fail {
            session.fail_peer.store(true, Ordering::SeqCst);
            assert!(iter.next().await.is_err());
        } else {
            session.peer.store(true, Ordering::SeqCst);
            tokio::select! {result=iter.next()=>panic!("cursor did not suspend: {result:?}"),_=session.entered.notified()=>{}}
        }
        assert_eq!(iter.next().await.unwrap().unwrap().id(), 1);
        assert_eq!(iter.next().await.unwrap().unwrap().id(), 2);
        assert!(iter.next().await.unwrap().is_none());
    }
    assert_eq!(
        model.lock().unwrap().global,
        [(0, 0), (0, 0), (9, 1), (0, 0), (0, 0), (9, 1)]
    );
    assert!(
        client
            .get_messages_by_id(tl::enums::InputPeer::PeerSelf, &[1])
            .await
            .unwrap()[0]
            .is_some()
    );
    assert!(
        client
            .get_messages_by_id(
                PeerRef {
                    id: PeerId::user_unchecked(456),
                    auth: PeerAuth::from_hash(1)
                },
                &[1]
            )
            .await
            .unwrap()[0]
            .is_none()
    );
    let repeated = client
        .get_messages_by_id(peer, &[2, 1, 2, 999, 1, 999])
        .await
        .unwrap();
    assert_eq!(
        repeated
            .iter()
            .map(|message| message.as_ref().map(|message| message.id()))
            .collect::<Vec<_>>(),
        [Some(2), Some(1), Some(2), None, Some(1), None]
    );
    for id in [123, 456] {
        let peer = PeerRef {
            id: PeerId::user_unchecked(id),
            auth: PeerAuth::from_hash(1),
        };
        assert_eq!(
            client
                .get_pinned_message(peer)
                .await
                .unwrap()
                .unwrap()
                .peer_id(),
            peer.id
        );
    }
}

async fn message_checks(
    client: Client,
    model: Arc<Mutex<Model>>,
    peer: PeerRef,
    state: State,
    peers: PeerMap,
) {
    let message = client.get_messages_by_id(peer, &[1, 2]).await.unwrap();
    let normal = message[0].as_ref().unwrap();
    let service = message[1].as_ref().unwrap();
    assert_eq!(normal.html_text(), "&lt;b&gt;x&lt;/b&gt; **x**");
    assert_eq!(
        numera_grammers_secret_chat::grammers_client::parsers::parse_markdown_message(
            &normal.markdown_text()
        )
        .0,
        normal.text()
    );
    assert_eq!(service.reply_to_message_id(), Some(42));
    assert_eq!(service.get_reply().await.unwrap().unwrap().id(), 42);
    let before = model.lock().unwrap().calls.len();
    assert!(normal.reply_album(vec![]).await.is_err());
    assert_eq!(model.lock().unwrap().calls.len(), before);
    let media = || {
        InputMedia::new().media(tl::types::InputMediaPhoto {
            spoiler: false,
            id: tl::types::InputPhoto {
                id: 1,
                access_hash: 1,
                file_reference: vec![],
            }
            .into(),
            ttl_seconds: None,
            live_photo: false,
            video: None,
        })
    };
    model.lock().unwrap().expected_reply = Some(1);
    assert_eq!(
        normal
            .reply_album(vec![InputMedia::new(), media()])
            .await
            .unwrap()
            .len(),
        1
    );
    model.lock().unwrap().expected_reply = None;
    assert_eq!(
        client.send_album(peer, vec![media()]).await.unwrap()[0]
            .as_ref()
            .unwrap()
            .id(),
        100
    );
    assert_eq!(
        client
            .send_message(peer, "combined response")
            .await
            .unwrap()
            .id(),
        100
    );
    assert_eq!(normal.forward_to(peer).await.unwrap().id(), 100);
    model.lock().unwrap().missing_forward = true;
    assert!(normal.forward_to(peer).await.is_err());
    model.lock().unwrap().missing_forward = false;
    Box::pin(ea3::accepted_sends(&client, &model, peer)).await;
    client
        .edit_message(
            peer,
            1,
            InputMessage::new().rich_message(InputRichMessage::html("<b>rich</b>")),
        )
        .await
        .unwrap();
    assert_eq!(model.lock().unwrap().rich_edits, 1);
    let inline = tl::types::UpdateInlineBotCallbackQuery {
        query_id: 2,
        user_id: 123,
        msg_id: tl::types::InputBotInlineMessageId {
            dc_id: 4,
            id: 1,
            access_hash: 1,
        }
        .into(),
        chat_instance: 1,
        data: Some(vec![1]),
        game_short_name: None,
    }
    .into();
    let Update::CallbackQuery(inline) = Update::from_raw(&client, inline, state, peers) else {
        panic!("inline")
    };
    inline.answer().edit("text only").await.unwrap();
}

async fn participant_checks(client: Client, model: Arc<Mutex<Model>>, peer: PeerRef) {
    let chat = PeerRef {
        id: PeerId::chat_unchecked(10),
        auth: PeerAuth::default(),
    };
    for forbidden in [None, Some(false), Some(true)] {
        model.lock().unwrap().forbidden = forbidden;
        let mut iter = client.iter_participants(chat);
        let expected = usize::from(forbidden != Some(false));
        let before = model.lock().unwrap().calls.len();
        assert_eq!(iter.total().await.unwrap(), expected);
        assert_eq!(iter.total().await.unwrap(), expected);
        while iter.next().await.unwrap().is_some() {}
        assert_eq!(iter.total().await.unwrap(), expected);
        assert!(iter.next().await.unwrap().is_none());
        assert_eq!(model.lock().unwrap().calls.len(), before + 1);
    }
    model.lock().unwrap().forbidden = None;
    let channel = PeerRef {
        id: PeerId::channel_unchecked(10),
        auth: PeerAuth::from_hash(1),
    };
    for group in [channel, chat] {
        model.lock().unwrap().role = 0;
        let builder = client
            .set_admin_rights(group, peer)
            .load_current()
            .await
            .unwrap();
        model.lock().unwrap().role = 1;
        builder.load_current().await.unwrap().await.unwrap();
        assert_eq!(
            model.lock().unwrap().admin_flags.last().unwrap(),
            &(false, String::new())
        );
    }
    model.lock().unwrap().role = 2;
    let builder = client
        .set_banned_rights(channel, peer)
        .load_current()
        .await
        .unwrap();
    model.lock().unwrap().role = 1;
    builder.load_current().await.unwrap().await.unwrap();
    assert_eq!(
        model.lock().unwrap().banned_flags.last().unwrap(),
        &(false, 0)
    );
    client
        .set_banned_rights(channel, peer)
        .duration(Duration::from_secs(u64::MAX))
        .await
        .unwrap();
    assert_eq!(model.lock().unwrap().banned_flags.last().unwrap().1, 0);
}
