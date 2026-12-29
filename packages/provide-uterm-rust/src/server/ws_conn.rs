// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! WebSocket connections: the upgrade, a sender that any task may hold, a
//! reader for the handler, and the hub's view of both.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::FromRequestParts;
use axum::http::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use tokio::sync::{watch, Mutex};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::WebSocketStream;

use super::auth::AuthPrincipal;
use super::core::{Admitted, Caller};
use super::encode_message;
use super::error::ApiError;
use super::gateways::{GatewayLogin, Visit};
use super::places::{self, Slot};
use super::state::AppState;
use super::visits::{Open, Visitor};
use super::ws_browser::{Attended, Outbox, Screens};
use crate::controlchannel::ws_bytes_to_channel_str;
use crate::deckmux::{self, AnonConn};
use crate::hub::{
    BrowserConn, BrowserSocket, HubError, PrincipalRef, Role as BrowserRole, SocketError, TermHub,
    WorkerConn, WorkerSocket,
};
use crate::serverauth::gateway_pass::KEY_ENDED_CLOSE_CODE;
use crate::serverauth::Principal;
use crate::wsalive::Alive;

type Socket = Alive<WebSocketStream<TokioIo<Upgraded>>>;

/// How long [`WsSender::close`] waits for the peer to answer.
pub const CLOSE_GRACE: Duration = Duration::from_secs(2);
/// How long the peer has to answer a close before the connection is dropped.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// Unsent bytes kept for a peer that does not read; beyond it writes fail.
const MAX_WRITE_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Longest close reason the protocol has room for.
const MAX_REASON_BYTES: usize = 123;

/// What a request to open a WebSocket has to have.
pub(crate) struct Handshake {
    upgrade: OnUpgrade,
    accept: HeaderValue,
}

impl Handshake {
    /// Reads it from a request, or says what is missing.
    pub(crate) fn read(parts: &mut Parts) -> Result<Self, ApiError> {
        let refuse = |message: &str| ApiError::detail(StatusCode::BAD_REQUEST, message);
        let connection = parts.headers.get_all(CONNECTION).iter();
        let upgrades = connection
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|option| option.trim().eq_ignore_ascii_case("upgrade"));
        if !upgrades {
            return Err(refuse("the Connection header must ask for an upgrade"));
        }
        let version = parts.headers.get(SEC_WEBSOCKET_VERSION);
        if version.is_none_or(|version| version != "13") {
            let refusal = ApiError::detail(
                StatusCode::UPGRADE_REQUIRED,
                "only WebSocket version 13 is supported",
            );
            return Err(refusal.with_header(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13")));
        }
        let key = parts.headers.get(SEC_WEBSOCKET_KEY);
        let accept = key.map(|key| HeaderValue::from_str(&derive_accept_key(key.as_bytes())));
        let Some(Ok(accept)) = accept else {
            return Err(refuse("the Sec-WebSocket-Key header is missing"));
        };
        // Absent when the request did not come over a connection of its own.
        let upgrade = parts.extensions.remove::<OnUpgrade>();
        let upgrade = upgrade.ok_or_else(|| refuse("the connection cannot be upgraded"))?;
        Ok(Self { upgrade, accept })
    }

    /// The answer that accepts it, and the connection once that is sent.
    pub(crate) fn accept(self) -> (OnUpgrade, Response) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let headers = response.headers_mut();
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(SEC_WEBSOCKET_ACCEPT, self.accept);
        (self.upgrade, response)
    }
}

/// A WebSocket handshake about to be accepted, as the argument of a handler on
/// a [`RouteGroup::websocket`](super::RouteGroup::websocket) route. Messages are
/// limited to the hub's `max_ws_message_bytes`.
///
/// This is axum's `ws` extractor written out: axum hides the socket's errors,
/// so an over-long message could not be told from a broken connection.
#[must_use]
pub struct WsUpgrade {
    upgrade: OnUpgrade,
    accept: HeaderValue,
    config: WebSocketConfig,
    slot: Option<Slot>,
    /// What it counts as while the key of an SSH gateway holds it open.
    key: Option<Arc<Visit>>,
    /// What it counts as while its opener may have it open.
    open: Option<Arc<Open>>,
    stop: watch::Receiver<bool>,
}

impl std::fmt::Debug for WsUpgrade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsUpgrade").finish_non_exhaustive()
    }
}

impl FromRequestParts<AppState> for WsUpgrade {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl std::future::Future<Output = Result<Self, ApiError>> {
        let slot = parts.extensions.get::<Slot>().cloned();
        let key = parts.extensions.remove::<Arc<Visit>>();
        let open = parts.extensions.remove::<Arc<Open>>();
        let Handshake { upgrade, accept } = match Handshake::read(parts) {
            Ok(parsed) => parsed,
            Err(error) => return std::future::ready(Err(error)),
        };
        let limit = state.hub.max_ws_message_bytes();
        let config = WebSocketConfig::default()
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit))
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_WRITE_BUFFER_BYTES);
        std::future::ready(Ok(Self {
            upgrade,
            accept,
            config,
            slot,
            key,
            open,
            stop: state.stop_signal(),
        }))
    }
}

impl WsUpgrade {
    /// Who asks for it: `principal`, and what they count as while they have it.
    pub(super) fn caller(&self, principal: &AuthPrincipal) -> Caller {
        Caller {
            visit: self.open.as_deref().map(|open| Visitor::clone(open)),
            principal: Arc::clone(&principal.0),
            only_watches: Arc::default(),
        }
    }

    /// Accepts the handshake and runs `run` with the open connection. When it
    /// returns the connection is dropped, whoever still holds a [`WsSender`].
    pub fn accept<F, Fut>(self, run: F) -> Response
    where
        F: FnOnce(WsSender, WsReader) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let Self {
            upgrade,
            accept,
            config,
            slot,
            key,
            open,
            stop,
        } = self;
        let (upgrade, response) = Handshake { upgrade, accept }.accept();
        // Counts as a connection for as long as it lives.
        places::spawn(slot, async move {
            // Fails when the client is already gone.
            let Ok(upgraded) = upgrade.await else {
                return;
            };
            let io = TokioIo::new(upgraded);
            let socket = WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await;
            let socket = Alive::new(socket);
            let login = key.as_ref().map(|key| Arc::clone(&key.login));
            let visitor = open.as_deref().map(|open| Visitor::clone(open));
            if let Some(visitor) = &visitor {
                visitor.settle().await;
            }
            let (sender, reader) = split(socket, stop, login, visitor);
            let end = EndOnDrop(sender.clone());
            run(sender, reader).await;
            drop(end);
            drop(open);
        });
        response
    }
}

/// Drops the socket when the handler is done, also when it panics.
struct EndOnDrop(WsSender);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        let shared = Arc::clone(&self.0 .0);
        shared.gone.store(true, Ordering::SeqCst);
        shared.give_up.send_replace(true);
        shared.ended.send_replace(true);
        // Whoever is writing now finds `gone` set and drops the sink.
        let sink = shared.sink.try_lock().ok().and_then(|mut sink| sink.take());
        drop(sink);
    }
}

struct Shared {
    /// `None` once the connection is over. The lock keeps messages whole.
    sink: Mutex<Option<SplitSink<Socket, Message>>>,
    closing: AtomicBool,
    gone: AtomicBool,
    /// Whether the reader has seen the end.
    ended: watch::Sender<bool>,
    /// Tells the reader to stop waiting for the peer.
    give_up: watch::Sender<bool>,
    /// Who opened it through an SSH gateway.
    login: Option<Arc<GatewayLogin>>,
    visitor: Option<Visitor>,
}

fn split(
    socket: Socket,
    stop: watch::Receiver<bool>,
    login: Option<Arc<GatewayLogin>>,
    visitor: Option<Visitor>,
) -> (WsSender, WsReader) {
    let (sink, stream) = socket.split();
    let shared = Arc::new(Shared {
        sink: Mutex::new(Some(sink)),
        closing: AtomicBool::new(false),
        gone: AtomicBool::new(false),
        ended: watch::Sender::new(false),
        give_up: watch::Sender::new(false),
        login,
        visitor,
    });
    let reader = WsReader {
        stream,
        give_up: shared.give_up.subscribe(),
        stop,
        sender: WsSender(Arc::clone(&shared)),
        over: false,
        peer_close: None,
    };
    (WsSender(shared), reader)
}

/// The writing end of a WebSocket. Clones write to the same connection, one
/// message at a time.
///
/// Dropping a send that is waiting is fine: the message is either not begun or
/// goes out whole with the next one.
#[derive(Clone)]
pub struct WsSender(Arc<Shared>);

impl std::fmt::Debug for WsSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsSender").finish_non_exhaustive()
    }
}

impl WsSender {
    async fn send(&self, message: Message) -> Result<(), SocketError> {
        let is_close = matches!(message, Message::Close(_));
        if let Some(visitor) = self.0.visitor.as_ref().filter(|_| !is_close) {
            // What changed while it was decided whether they are let in.
            visitor.settle().await;
        }
        let mut guard = self.0.sink.lock().await;
        let Some(sink) = guard.as_mut() else {
            return Err(SocketError("the connection is closed".to_owned()));
        };
        if !is_close && self.how_it_ended().is_some() {
            return Err(SocketError("what opened it opens it no more".to_owned()));
        }
        let sent = sink.send(message).await;
        if self.0.gone.load(Ordering::SeqCst) {
            guard.take();
        }
        sent.map_err(|error| SocketError(error.to_string()))
    }

    /// With what to close the connection, once what opened it opens it no more:
    /// an SSH key, a link, a sign-in, or whatever else its opener had.
    pub(super) fn how_it_ended(&self) -> Option<(u16, &'static str)> {
        let key = self.0.login.as_ref().and_then(|login| login.ended());
        let key = key.map(|end| (KEY_ENDED_CLOSE_CODE, end.close_reason()));
        key.or_else(|| Some(self.0.visitor.as_ref()?.end()?.cause.close()))
    }

    /// Waits for that. For a connection that nothing can end it is never.
    pub(super) async fn has_ended(&self) -> (u16, &'static str) {
        let key = async {
            match &self.0.login {
                Some(login) => (KEY_ENDED_CLOSE_CODE, login.end().await.close_reason()),
                None => std::future::pending().await,
            }
        };
        let right = async {
            match &self.0.visitor {
                Some(visitor) => visitor.ended().await.cause.close(),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            how = key => how,
            how = right => how,
        }
    }

    /// Sends a text message: an encoded frame.
    ///
    /// # Errors
    ///
    /// When the connection is closed or the peer has stopped reading for too
    /// long.
    pub async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.send(Message::Text(payload.into())).await
    }

    /// Sends a binary message.
    ///
    /// # Errors
    ///
    /// As [`WsSender::send_text`].
    pub async fn send_binary(&self, payload: impl Into<Bytes>) -> Result<(), SocketError> {
        self.send(Message::Binary(payload.into())).await
    }

    /// Closes the connection, waiting up to [`CLOSE_GRACE`] for the peer. The
    /// close goes on in the background after that and the connection is dropped
    /// after [`CLOSE_TIMEOUT`], so a peer that never answers holds nobody up.
    ///
    /// The connection's own handler calls [`WsReader::close`] instead: nobody
    /// would read the answer while it waits here.
    ///
    /// # Errors
    ///
    /// When the peer did not answer within the grace.
    pub async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        let mut ended = self.0.ended.subscribe();
        if !self.0.closing.swap(true, Ordering::SeqCst) {
            let (sender, frame) = (self.clone(), close_frame(code, reason));
            tokio::spawn(async move {
                let handshake = async {
                    if sender.send(frame).await.is_ok() {
                        let mut ended = sender.0.ended.subscribe();
                        // The sender of the signal lives in `sender`.
                        let _ = ended.wait_for(|ended| *ended).await;
                    }
                };
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, handshake).await;
                sender.0.give_up.send_replace(true);
            });
        }
        let ended = async { ended.wait_for(|ended| *ended).await.is_ok() };
        match tokio::time::timeout(CLOSE_GRACE, ended).await {
            Ok(_) => Ok(()),
            Err(_) => Err(SocketError(
                "the close was not answered in time; closing in the background".to_owned(),
            )),
        }
    }
}

fn close_frame(code: u16, reason: &str) -> Message {
    let mut end = 0;
    for (start, character) in reason.char_indices() {
        let next = start + character.len_utf8();
        if next > MAX_REASON_BYTES {
            break;
        }
        end = next;
    }
    Message::Close(Some(CloseFrame {
        code: code.into(),
        reason: reason.get(..end).unwrap_or_default().into(),
    }))
}

/// A message from the peer. Pings are answered and closes handled underneath.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    /// Text.
    Text(String),
    /// Bytes.
    Binary(Bytes),
}

impl WsMessage {
    /// The message as control-channel text; bytes that are not UTF-8 come out
    /// one character each.
    #[must_use]
    pub fn into_channel_text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Binary(bytes) => ws_bytes_to_channel_str(&bytes),
        }
    }
}

/// The reading end of a WebSocket, for the one task that handles it.
pub struct WsReader {
    stream: SplitStream<Socket>,
    give_up: watch::Receiver<bool>,
    /// The server's shutdown.
    stop: watch::Receiver<bool>,
    sender: WsSender,
    over: bool,
    peer_close: Option<u16>,
}

impl std::fmt::Debug for WsReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsReader")
            .field("over", &self.over)
            .finish_non_exhaustive()
    }
}

/// Which close code answers a read error, if the peer can still be told.
fn code_for(error: &Error) -> Option<u16> {
    match error {
        Error::Capacity(_) => Some(1009),
        Error::Utf8(_) => Some(1007),
        Error::Protocol(_) => Some(1002),
        _ => None,
    }
}

impl WsReader {
    /// The next message; `None` once the connection is over. A message that is
    /// too large ends it with code 1009, the server's shutdown with 1012. When
    /// what opened it opens it no more nothing is read either, and the handler's
    /// [`close`](Self::close) says why.
    /// Dropping the call loses nothing.
    pub async fn next(&mut self) -> Option<WsMessage> {
        while !self.over {
            let given_up = async {
                let _ = self.give_up.wait_for(|stop| *stop).await;
            };
            let stopping = async {
                let _ = self.stop.wait_for(|stop| *stop).await;
            };
            let received = tokio::select! {
                biased;
                () = given_up => None,
                _ = self.sender.has_ended() => return None,
                () = stopping => {
                    self.shake_hands(1012, "server shutting down").await;
                    return None;
                }
                received = self.stream.next() => received,
            };
            match received {
                Some(Ok(Message::Text(text))) => return Some(WsMessage::Text(text.to_string())),
                Some(Ok(Message::Binary(bytes))) => return Some(WsMessage::Binary(bytes)),
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Ok(Message::Close(frame))) => {
                    self.peer_close = frame.map(|frame| frame.code.into());
                    // Polling on flushes the answer.
                    let _ = tokio::time::timeout(CLOSE_GRACE, self.stream.next()).await;
                    self.end();
                }
                Some(Err(error)) => {
                    if let Some(code) = code_for(&error) {
                        let told = self.sender.send(close_frame(code, ""));
                        let _ = tokio::time::timeout(CLOSE_GRACE, told).await;
                    }
                    self.end();
                }
                None => self.end(),
            }
        }
        None
    }

    fn end(&mut self) {
        self.over = true;
        self.sender.0.ended.send_replace(true);
    }

    /// The code the peer closed with, if it closed with one.
    #[must_use]
    pub fn peer_close_code(&self) -> Option<u16> {
        self.peer_close
    }

    /// Closes the connection and waits up to [`CLOSE_GRACE`] for the peer,
    /// discarding what it still sends.
    pub async fn close(mut self, code: u16, reason: &str) {
        self.shake_hands(code, reason).await;
    }

    async fn shake_hands(&mut self, code: u16, reason: &str) {
        let (code, reason) = self.sender.how_it_ended().unwrap_or((code, reason));
        self.sender.0.closing.store(true, Ordering::SeqCst);
        let handshake = async {
            if self.sender.send(close_frame(code, reason)).await.is_ok() {
                // An error or the end: either way there is no more to wait for.
                while matches!(self.stream.next().await, Some(Ok(_))) {}
            }
        };
        let _ = tokio::time::timeout(CLOSE_GRACE, handshake).await;
        self.end();
    }
}

struct BrowserConnection {
    /// `None` while it is decided whether there will be a connection.
    sender: Option<WsSender>,
    principal: PrincipalRef,
    holder: String,
    only_watches: Arc<AtomicBool>,
}

impl BrowserConnection {
    fn new(caller: &Caller, sender: Option<WsSender>) -> Self {
        // Test mode notes no visits, and knows no links.
        let holder = caller.visit.as_ref().and_then(|visit| visit.holder());
        Self {
            sender,
            holder: holder.unwrap_or_else(|| caller.principal.holder(None)),
            principal: PrincipalRef::Principal((&*caller.principal).into()),
            only_watches: Arc::clone(&caller.only_watches),
        }
    }

    fn sender(&self) -> Result<&WsSender, SocketError> {
        let sender = self.sender.as_ref();
        sender.ok_or_else(|| SocketError("there is no connection yet".to_owned()))
    }
}

#[async_trait]
impl BrowserSocket for BrowserConnection {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.sender()?.send_text(payload).await
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        self.sender()?.close(code, reason).await
    }

    fn principal(&self) -> Option<PrincipalRef> {
        Some(self.principal.clone())
    }

    fn holder(&self) -> Option<String> {
        Some(self.holder.clone())
    }

    fn only_watches(&self) -> bool {
        self.only_watches.load(Ordering::SeqCst)
    }
}

/// The screen of a session, as one of its browsers may see it.
struct SessionScreens {
    hub: TermHub,
    worker_id: String,
    browser: OnceLock<Weak<dyn BrowserSocket>>,
}

#[async_trait]
impl Screens for SessionScreens {
    async fn last(&self) -> Result<Option<String>, String> {
        let Some(browser) = self.browser.get().and_then(Weak::upgrade) else {
            return Ok(None);
        };
        let browser = BrowserConn::from_arc(browser);
        let screen = self.hub.get_last_snapshot(&self.worker_id, Some(&browser));
        let screen = screen.await.map_err(|error| error.to_string())?;
        Ok(screen.as_ref().map(encode_message))
    }

    async fn ask(&self) {
        if let Some(browser) = self.browser.get().and_then(Weak::upgrade) {
            self.hub
                .request_screen_for(&self.worker_id, &BrowserConn::from_arc(browser))
                .await;
        }
    }
}

struct WorkerConnection(WsSender);

#[async_trait]
impl WorkerSocket for WorkerConnection {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.0.send_text(payload).await
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        self.0.close(code, reason).await
    }
}

impl deckmux::Principal for Principal {
    fn subject_id(&self) -> &str {
        &self.subject_id
    }

    fn person(&self) -> String {
        Self::person(self)
    }

    fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
}

/// A browser connection the hub may register. Keep it until the connection's
/// handler returns: the hub's role decision looks the caller up through it.
pub struct AdmittedBrowser {
    admitted: Admitted,
    anonymous: Arc<AnonConn>,
    attended: Attended,
}

impl std::fmt::Debug for AdmittedBrowser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdmittedBrowser")
            .field("conn", &self.admitted.conn)
            .finish_non_exhaustive()
    }
}

impl AdmittedBrowser {
    /// The handle to give the hub.
    #[must_use]
    pub fn conn(&self) -> &BrowserConn {
        &self.admitted.conn
    }

    /// Through what it is sent everything.
    pub(super) fn outbox(&self) -> &Outbox {
        self.attended.outbox()
    }

    /// The connection's presence identity, for a caller without a name.
    #[must_use]
    pub fn anonymous(&self) -> &Arc<AnonConn> {
        &self.anonymous
    }
}

impl AppState {
    /// As what `caller` gets the terminal of `worker_id`, before there is a
    /// connection.
    ///
    /// # Errors
    ///
    /// [`HubError::Rejected`] when they do not get it, any other when that could
    /// not be decided.
    pub(super) async fn role_of_browser(
        &self,
        worker_id: &str,
        caller: &Caller,
    ) -> Result<BrowserRole, HubError> {
        if self.test_mode {
            return Ok(BrowserRole::Admin);
        }
        let asking = BrowserConn::new(BrowserConnection::new(caller, None));
        let asking = self.roles.admit(asking, caller.clone());
        let role = self.hub.resolve_role_for_browser(&asking.conn, worker_id);
        role.await
    }

    /// Ties an open connection to its caller and to the session it is to
    /// follow, ready for
    /// [`TermHub::register_browser`](crate::hub::TermHub::register_browser).
    /// Send through its handle from here on, so that the order is kept.
    pub(super) fn admit_browser(
        &self,
        worker_id: &str,
        sender: WsSender,
        caller: Caller,
    ) -> AdmittedBrowser {
        let under = BrowserConnection::new(&caller, Some(sender));
        let screens = Arc::new(SessionScreens {
            hub: self.hub.clone(),
            worker_id: worker_id.to_owned(),
            browser: OnceLock::new(),
        });
        let idle_limit = Duration::try_from_secs_f64(self.hub.config().ws_idle_timeout_s);
        let attended = Outbox::open(
            &self.paces,
            worker_id,
            Arc::new(under),
            Arc::<SessionScreens>::clone(&screens),
            idle_limit.unwrap_or(Duration::MAX),
        );
        let socket: Arc<dyn BrowserSocket> = Arc::new(attended.outbox().clone());
        screens.browser.get_or_init(|| Arc::downgrade(&socket));
        let conn = BrowserConn::from_arc(socket);
        AdmittedBrowser {
            admitted: self.roles.admit(conn, caller),
            anonymous: Arc::default(),
            attended,
        }
    }
}

/// An open connection as a worker, ready for
/// [`TermHub::register_worker`](crate::hub::TermHub::register_worker).
#[must_use]
pub fn worker_conn(sender: WsSender) -> WorkerConn {
    WorkerConn::new(WorkerConnection(sender))
}
