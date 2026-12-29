// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The manager's WebSocket routes: one that is sent the swarm status whenever it
//! changes, and one that a tool holds open for as long as it uses the manager.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt as _, StreamExt as _};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use super::core::{cancelled, AgentManager, SinkError, StatusSink};
use super::log;
use crate::server::places::{self, Slot};
use crate::server::Handshake;
use crate::wsalive::Alive;

type Socket = Alive<WebSocketStream<TokioIo<Upgraded>>>;

/// Told to whom a socket is refused.
const REFUSED: u16 = 4403;
/// Longest message a client may send. Nothing it says is listened to.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Status messages kept for a client that does not read them; one more and it is
/// let go.
const WAITING_MESSAGES: usize = 64;
/// How long a client may take to receive one message, or to answer a close.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// A request to open a WebSocket.
pub(super) struct Opening {
    handshake: Handshake,
    slot: Option<Slot>,
}

impl Opening {
    /// Reads the request, or says what is wrong with it.
    pub(super) fn read(parts: &mut Parts) -> Result<Self, Response> {
        let slot = parts.extensions.get::<Slot>().cloned();
        let handshake = Handshake::read(parts).map_err(IntoResponse::into_response)?;
        Ok(Self { handshake, slot })
    }

    /// Accepts it and has `run` hold the open socket.
    fn accept<F, Fut>(self, run: F) -> Response
    where
        F: FnOnce(Socket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let Self { handshake, slot } = self;
        let (upgrade, response) = handshake.accept();
        // Counts as a connection for as long as it lives.
        places::spawn(slot, async move {
            // Fails when the client is already gone.
            let Ok(upgraded) = upgrade.await else {
                return;
            };
            let limits = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE_BYTES))
                .max_frame_size(Some(MAX_MESSAGE_BYTES));
            let io = TokioIo::new(upgraded);
            let socket = WebSocketStream::from_raw_socket(io, Role::Server, Some(limits)).await;
            run(Alive::new(socket)).await;
        });
        response
    }

    /// Accepts it only to say that it is refused: a browser tells its page
    /// nothing of an upgrade that failed.
    pub(super) fn refuse(self) -> Response {
        self.accept(|socket| end(socket, REFUSED.into()))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Opening {
    type Rejection = Response;

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl std::future::Future<Output = Result<Self, Response>> {
        std::future::ready(Self::read(parts))
    }
}

/// Closes a socket and waits a moment for the answer.
async fn end(mut socket: Socket, code: CloseCode) {
    let reason = "".into();
    let closing = async {
        // Fails when the client is already gone.
        let _ = socket
            .send(Message::Close(Some(CloseFrame { code, reason })))
            .await;
        while let Some(Ok(_)) = socket.next().await {}
    };
    let _ = tokio::time::timeout(SEND_TIMEOUT, closing).await;
}

/// Waits until the client is gone.
async fn gone(socket: &mut Socket) {
    while let Some(Ok(message)) = socket.next().await {
        if message.is_close() {
            // Answered by now, or as soon as the socket is read again.
            let _ = socket.next().await;
            return;
        }
    }
}

pub(super) fn routes() -> Router<Arc<AgentManager>> {
    Router::new()
        .route("/ws/swarm", get(swarm))
        .route("/ws/mcp-client", get(mcp_client))
}

struct Watcher(mpsc::Sender<String>);

impl StatusSink for Watcher {
    fn send_text(&self, message: &str) -> Result<(), SinkError> {
        self.0.try_send(message.to_owned()).map_err(|_| SinkError)
    }
}

async fn swarm(State(manager): State<Arc<AgentManager>>, opening: Opening) -> Response {
    opening.accept(|socket| show(manager, socket))
}

/// Sends a client the status whenever it changes.
async fn show(manager: Arc<AgentManager>, mut socket: Socket) {
    let mut stop = manager.leaving();
    let (sender, mut statuses) = mpsc::channel(WAITING_MESSAGES);
    let id = manager.register_sink(Arc::new(Watcher(sender)));
    let code = loop {
        let status = tokio::select! {
            biased;
            () = cancelled(&mut stop) => break Some(CloseCode::Restart),
            () = gone(&mut socket) => break None,
            status = statuses.recv() => status,
        };
        // It was let go when it did not keep up.
        let Some(status) = status else {
            break Some(CloseCode::Again);
        };
        let sent = tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::text(status)));
        if !matches!(sent.await, Ok(Ok(()))) {
            break None;
        }
    };
    manager.unregister_sink(id);
    if let Some(code) = code {
        end(socket, code).await;
    }
}

async fn mcp_client(State(manager): State<Arc<AgentManager>>, opening: Opening) -> Response {
    opening.accept(|socket| hold(manager, socket))
}

/// Counts a tool for as long as its socket is open.
async fn hold(manager: Arc<AgentManager>, mut socket: Socket) {
    let mut stop = manager.leaving();
    let clients = manager.mcp_clients();
    clients.send_modify(|count| *count += 1);
    log::info("mcp_client_registered", json!({"total": *clients.borrow()}));
    let is_stopping = tokio::select! {
        () = cancelled(&mut stop) => true,
        () = gone(&mut socket) => false,
    };
    clients.send_modify(|count| *count -= 1);
    log::info(
        "mcp_client_unregistered",
        json!({"remaining": *clients.borrow()}),
    );
    if is_stopping {
        end(socket, CloseCode::Restart).await;
    }
}
