// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Passes logins on to another server: the events, and the terminal through a
//! tunnel.
//!
//! The terminal is taken from the hub, as a browser would take it, so the
//! session itself keeps all of its output.

use std::time::Duration;

use async_trait::async_trait;
use axum::http::HeaderMap;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::controlchannel::Chunk;
use crate::hub::{BrowserConn, BrowserSocket, PrincipalRef, Role, SocketError};
use crate::pty::{PamEvent, PamMode};
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::server::{log_info, log_warn, AppState, FrameReader};
use crate::serverauth::{bearer_headers, Egress, HttpClient, WebhookError};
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
/// Clears a terminal, before a screen is drawn on it anew.
const CLEAR: &str = "\x1b[H\x1b[2J";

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
            client: HttpClient::new(TIMEOUT, state.egress.clone()),
        })
    }

    /// The URL, the headers and the body of a request.
    fn request(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<(String, HeaderMap, Vec<u8>), WebhookError> {
        let headers = bearer_headers(Some(&self.token))?;
        let body = dumps(body, &DumpsOptions::WIRE).into_bytes();
        Ok((format!("{}{path}", self.url), headers, body))
    }

    async fn tell(&self, path: &str, body: &Value) -> Result<(), WebhookError> {
        let (url, headers, body) = self.request(path, body)?;
        self.client.tell(&url, headers, body).await
    }

    /// Reports an event, if it can.
    pub(super) async fn forward(&self, event: &Value) {
        if let Err(error) = self.tell("/api/pam-events", event).await {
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
        let (url, headers, body) = self.request("/api/tunnels", &request)?;
        let reply = self.client.post(&url, headers, body).await?;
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

/// The client of a tunnel. The relay named a server of its own, so it is
/// checked like one of the operator's.
async fn client_of(egress: &Egress, endpoint: &str, token: &str) -> Result<Client, BridgeError> {
    let client = Client::new(endpoint, token)?;
    let route = egress.operator_route(endpoint).await;
    Ok(client.along(route.map_err(WebhookError::from)?))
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
        let client = client_of(&state.egress, &endpoint, &token).await?;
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
        let joined = match registered.await {
            Ok(joined) => joined,
            Err(error) => {
                client.close().await;
                tap.forget();
                return Err(error.into());
            }
        };
        // The one known may be of long ago.
        state.hub.request_snapshot(id).await;
        log_info(&format!("pam_tunnel_started session_id={id}"));
        Ok(Self(tokio::spawn(async move {
            let ended = tokio::select! {
                ended = send_output(&tap, &client, joined.initial_snapshot, output) => ended,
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

/// What the far terminal is to be sent. A session may tell its output, or only
/// its screens; those of one that does are drawn already.
#[derive(Default)]
struct Shown {
    has_output: bool,
    /// Whether the session has shown a screen since the bridge joined it.
    has_screen: bool,
}

impl Shown {
    /// What `chunk` shows, which is nothing if it is for browsers.
    fn draw(&mut self, chunk: Chunk) -> String {
        match chunk {
            Chunk::Data(data) => {
                self.has_output = true;
                data
            }
            Chunk::Control(frame) => {
                if frame.get("type").and_then(Value::as_str) != Some("snapshot")
                    || (self.has_output && self.has_screen)
                {
                    return String::new();
                }
                self.has_screen = true;
                screen_of(&frame)
            }
            Chunk::Garbled(_) => String::new(),
        }
    }
}

/// What draws the screen of a `snapshot`, and leaves the cursor where it is.
fn screen_of(snapshot: &Map<String, Value>) -> String {
    let screen = snapshot.get("screen").and_then(Value::as_str);
    let screen = screen.unwrap_or_default().replace('\n', "\r\n");
    let at = |axis: &str| snapshot.get("cursor")?.get(axis)?.as_u64()?.checked_add(1);
    let cursor = at("y").zip(at("x"));
    let cursor = cursor.map(|(row, column)| format!("\x1b[{row};{column}H"));
    format!("{CLEAR}{screen}{}", cursor.unwrap_or_default())
}

async fn send_output(
    tap: &Tap,
    client: &Client,
    last: Option<Map<String, Value>>,
    mut output: mpsc::Receiver<String>,
) -> Result<(), ClientError> {
    let mut reader = FrameReader::new(tap.state.hub.max_ws_message_bytes());
    let mut shown = Shown::default();
    let mut texts: Vec<String> = last.iter().map(screen_of).collect();
    loop {
        for text in texts.iter().filter(|text| !text.is_empty()) {
            client.send_data(text.as_bytes(), CHANNEL_DATA).await?;
        }
        let Some(message) = output.recv().await else {
            return Ok(());
        };
        let chunks = reader.read(&message).unwrap_or_default();
        texts = chunks.into_iter().map(|chunk| shown.draw(chunk)).collect();
    }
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

#[cfg(test)]
mod tests {
    use axum::Router;
    use serde_json::json;

    use super::super::tests::{answers, asking, reaching};
    use super::*;

    #[tokio::test]
    async fn an_endpoint_is_checked_like_the_relay_itself() {
        let corpus = answers();
        let rows = corpus["tunnel_endpoint"].as_array().unwrap();
        assert_eq!(rows.len(), 16);
        for row in rows {
            let egress = reaching(&row["resolved"], row["egress_proxy_url"].as_str());
            let endpoint = row["ws_endpoint"].as_str().unwrap();
            let Ok(client) = client_of(&egress, endpoint, "token").await else {
                assert_eq!(row["dialled"], json!(null), "{row}");
                continue;
            };
            let route = client.route().unwrap();
            assert_eq!(json!(route.url.port_or_known_default()), row["port"]);
            assert_eq!(json!(route.url.scheme() == "wss"), row["tls"], "{row}");
            // A proxy is asked for the name, and nothing else is dialled.
            let is_proxied = route.way.proxy.is_some();
            assert_eq!(is_proxied, !row["proxy"].is_null(), "{row}");
            let dialled = if is_proxied {
                json!(route.url.host_str())
            } else {
                json!(route.way.addresses.first())
            };
            assert_eq!(dialled, row["dialled"], "{row}");
        }
    }

    #[test]
    fn a_screen_is_drawn_unless_its_output_was() {
        let snapshot = |screen: &str, more: Value| {
            let mut frame = json!({"type": "snapshot", "screen": screen});
            let frame = frame.as_object_mut().unwrap();
            frame.extend(more.as_object().unwrap().clone());
            Chunk::Control(frame.clone())
        };
        let mut shown = Shown::default();
        // A session that tells its screens only is drawn anew each time.
        for (screen, more, drawn) in [
            ("a\nb", json!({}), "\x1b[H\x1b[2Ja\r\nb"),
            (
                "c",
                json!({"cursor": {"x": 3, "y": 0}}),
                "\x1b[H\x1b[2Jc\x1b[1;4H",
            ),
            ("", json!({"cursor": {"x": 3}}), "\x1b[H\x1b[2J"),
        ] {
            assert_eq!(shown.draw(snapshot(screen, more)), drawn);
        }
        assert_eq!(shown.draw(Chunk::Data("out".to_owned())), "out");
        assert_eq!(shown.draw(snapshot("out", json!({}))), "");

        // What was printed before the bridge joined is on the first one.
        let mut shown = Shown::default();
        assert_eq!(shown.draw(Chunk::Data("late".to_owned())), "late");
        let first = shown.draw(snapshot("early late", json!({})));
        assert_eq!(first, "\x1b[H\x1b[2Jearly late");
        assert_eq!(shown.draw(snapshot("early late", json!({}))), "");

        let presence = object_of(&json!({"type": "presence", "screen": "x"}));
        assert_eq!(Shown::default().draw(Chunk::Control(presence)), "");
    }

    fn object_of(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[tokio::test]
    async fn an_answer_is_read_up_to_its_limit() {
        for (body, taken) in asking("pam_relay_tunnel") {
            let router = Router::new().fallback(move || std::future::ready(body.clone()));
            let relay = Relay {
                url: super::super::tests::serve(router).await,
                token: Secret::from("t"),
                client: HttpClient::new(TIMEOUT, reaching(&json!([]), None)),
            };
            assert_eq!(relay.tunnel("s1", "d").await.is_ok(), taken);
            // What is said about an event does not matter.
            let (url, headers, body) = relay.request("/x", &json!({})).unwrap();
            assert!(relay.client.tell(&url, headers, body).await.is_ok());
        }
    }
}
