// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Passes logins on to another server: the events, and the terminal through a
//! tunnel.
//!
//! The terminal is taken from the hub, as a browser would take it, so the
//! session itself keeps all of its output.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::super::discovery::bearer_headers;
use crate::controlchannel::Chunk;
use crate::hub::{BrowserConn, BrowserSocket, PrincipalRef, Role, SocketError};
use crate::pty::{PamEvent, PamMode};
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::server::{log_info, log_warn, AppState, FrameReader};
use crate::serverauth::{
    assert_webhook_target_allowed, HttpClient, Reply, SystemResolver, WebhookError,
};
use crate::serverconfig::Secret;
use crate::transports::Utf8Decoder;
use crate::tunnelclient::{Client, ClientError, CHANNEL_DATA};

/// How long the other server may take to answer.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Screen updates waiting for the tunnel. Beyond it the hub waits, and then
/// gives up on the bridge.
const QUEUE: usize = 256;
/// The size the remote terminal opens with.
const SIZE: (u16, u16) = (80, 24);

/// The other server.
pub(super) struct Relay {
    url: String,
    token: Secret,
    client: HttpClient,
}

impl Relay {
    /// The one configured, if there is one.
    pub(super) fn configured(state: &AppState) -> Option<Self> {
        let pam = &state.config.pam;
        let url = pam.relay_url.as_deref().filter(|url| !url.is_empty())?;
        let token = pam.relay_token.as_ref()?;
        (!token.expose().is_empty()).then(|| Self {
            url: url.trim_end_matches('/').to_owned(),
            token: token.clone(),
            client: HttpClient::new(TIMEOUT, Some(Arc::new(SystemResolver))),
        })
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Reply, WebhookError> {
        assert_webhook_target_allowed(&self.url, &SystemResolver).await?;
        let headers = bearer_headers(Some(&self.token))?;
        let body = dumps(body, &DumpsOptions::WIRE).into_bytes();
        let url = format!("{}{path}", self.url);
        self.client.post(&url, headers, body).await
    }

    /// Reports an event, if it can.
    pub(super) async fn forward(&self, event: &Value) {
        if let Err(error) = self.post("/api/pam-events", event).await {
            log_warn(&format!("pam_relay_forward_failed error={error}"));
        }
    }

    /// Asks for a tunnel: where it is and the token to serve it with.
    async fn tunnel(&self, id: &str, display_name: &str) -> Result<(String, String), WebhookError> {
        let request = json!({
            "session_id": id,
            "display_name": display_name,
            "tunnel_type": "terminal",
        });
        let reply = self.post("/api/tunnels", &request).await?;
        let body = std::str::from_utf8(&reply.body).ok();
        let body = body.and_then(|body| loads(body).ok()).unwrap_or_default();
        let field = |name: &str| body.get(name).and_then(Value::as_str).map(str::to_owned);
        match (field("ws_endpoint"), field("worker_token")) {
            (Some(endpoint), Some(token)) => Ok((endpoint, token)),
            _ => Err(WebhookError::Response("not a tunnel")),
        }
    }
}

/// Why a login's terminal is not bridged.
#[derive(Debug, thiserror::Error)]
pub(super) enum BridgeError {
    #[error(transparent)]
    Relay(#[from] WebhookError),
    #[error(transparent)]
    Tunnel(#[from] ClientError),
    #[error(transparent)]
    Hub(#[from] crate::hub::HubError),
}

/// A session's terminal, joined to a tunnel for as long as this lives.
pub(super) struct Bridge(JoinHandle<()>);

impl Drop for Bridge {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Bridge {
    /// Joins session `id` to a new tunnel of `relay`. What the far side types
    /// is only passed on if `writable`.
    pub(super) async fn start(
        state: &AppState,
        relay: &Relay,
        id: &str,
        display_name: &str,
        writable: bool,
    ) -> Result<Self, BridgeError> {
        let (endpoint, token) = relay.tunnel(id, display_name).await?;
        // The answer names a server of its own.
        assert_webhook_target_allowed(&endpoint, &SystemResolver)
            .await
            .map_err(WebhookError::from)?;
        let client = Client::new(&endpoint, &token)?;
        client.connect().await?;
        if let Err(error) = client.open_terminal(SIZE.0, SIZE.1).await {
            client.close().await;
            return Err(error.into());
        }
        let (sender, output) = mpsc::channel(QUEUE);
        let tap = Tap {
            state: state.clone(),
            session_id: id.to_owned(),
            conn: BrowserConn::new(TapSocket {
                sender,
                subject: format!("pam-relay:{id}"),
            }),
        };
        // An error leaves nothing behind, so `tap` has no need to clean up.
        let registered = state
            .hub
            .register_browser(id, &tap.conn, Role::Admin, false);
        if let Err(error) = registered.await {
            client.close().await;
            tap.forget();
            return Err(error.into());
        }
        log_info(&format!("pam_tunnel_started session_id={id}"));
        Ok(Self(tokio::spawn(async move {
            let ended = tokio::select! {
                ended = send_output(&tap, &client, output) => ended,
                ended = receive_input(&tap, &client, writable) => ended,
            };
            if let Err(error) = ended {
                log_warn(&format!(
                    "pam_tunnel_ended session_id={} error={error}",
                    tap.session_id
                ));
            }
            client.close().await;
        })))
    }
}

/// The bridge's place among the session's browsers, given up when dropped.
struct Tap {
    state: AppState,
    session_id: String,
    conn: BrowserConn,
}

impl Tap {
    /// Drops it without telling the hub, which does not know it.
    fn forget(mut self) {
        self.session_id.clear();
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        if self.session_id.is_empty() {
            return;
        }
        let (state, conn) = (self.state.clone(), self.conn.clone());
        let id = std::mem::take(&mut self.session_id);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            let cleaned = state.hub.cleanup_browser_disconnect(&id, &conn, false);
            if let Err(error) = cleaned.await {
                log_warn(&format!(
                    "pam_tunnel_cleanup_failed session_id={id} error={error}"
                ));
            }
        });
    }
}

struct TapSocket {
    sender: mpsc::Sender<String>,
    subject: String,
}

#[async_trait]
impl BrowserSocket for TapSocket {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        let sent = self.sender.send(payload.to_owned()).await;
        sent.map_err(|_| SocketError("the bridge has ended".to_owned()))
    }

    fn principal(&self) -> Option<PrincipalRef> {
        Some(PrincipalRef::Name(self.subject.clone()))
    }
}

async fn send_output(
    tap: &Tap,
    client: &Client,
    mut output: mpsc::Receiver<String>,
) -> Result<(), ClientError> {
    let mut reader = FrameReader::new(tap.state.hub.max_ws_message_bytes());
    while let Some(message) = output.recv().await {
        // Everything but terminal output is for browsers.
        for chunk in reader.read(&message).unwrap_or_default() {
            if let Chunk::Data(data) = chunk {
                client.send_data(data.as_bytes(), CHANNEL_DATA).await?;
            }
        }
    }
    Ok(())
}

async fn receive_input(tap: &Tap, client: &Client, writable: bool) -> Result<(), ClientError> {
    let mut decoder = Utf8Decoder::default();
    loop {
        let frame = client.recv().await?;
        if frame.is_eof() {
            return Ok(());
        }
        if !writable || frame.channel != CHANNEL_DATA {
            continue;
        }
        let text = decoder.decode(&frame.payload);
        if text.is_empty() {
            continue;
        }
        let mut input = Map::new();
        input.insert("type".to_owned(), "input".into());
        input.insert("data".to_owned(), text.into());
        input.insert("ts".to_owned(), tap.state.clock.wall().into());
        tap.state
            .hub
            .send_worker(&tap.session_id, &input, None)
            .await;
    }
}

/// An event as the other server's `/api/pam-events` takes it.
pub(super) fn wire(event: &PamEvent, opened: bool) -> Value {
    let mut wire = json!({
        "event": if opened { "open" } else { "close" },
        "username": event.username,
        "tty": event.tty,
        "pid": event.pid,
    });
    if let Some(wire) = wire.as_object_mut().filter(|_| opened) {
        wire.insert(
            "mode".to_owned(),
            match event.mode {
                PamMode::Notify => "notify",
                PamMode::Capture => "capture",
            }
            .into(),
        );
    }
    wire
}
