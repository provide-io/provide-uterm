// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Passes logins on to another server: the events, and the terminal through a
//! tunnel.
//!
//! The terminal is taken from the hub, as a browser would take it, so the
//! session itself keeps all of its output. A relay that reads slowly is behind
//! an outbox of its own, and nobody here waits for it.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::HeaderMap;
use serde_json::{json, Map, Value};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::controlchannel::Chunk;
use crate::hub::{BrowserConn, BrowserSocket, PrincipalRef, Role, SocketError};
use crate::pty::{PamEvent, PamMode};
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::server::ws_browser::{Attended, Outbox, Paces, Screens};
use crate::server::{log_info, log_warn, AppState, FrameReader};
use crate::serverauth::{bearer_headers, Egress, HttpClient, WebhookError};
use crate::serverconfig::Secret;
use crate::transports::Utf8Decoder;
use crate::tunnelclient::{Client, ClientError, CHANNEL_DATA};

/// How long the other server may take to answer.
const TIMEOUT: Duration = Duration::from_secs(5);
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
        let hub = &state.hub;
        let far = Arc::new(Far {
            client,
            shown: Mutex::new(Shown::new(hub.max_ws_message_bytes())),
            subject: format!("pam-relay:{id}"),
            state: state.clone(),
            session_id: id.to_owned(),
        });
        // One that reads nothing at all is not waited for any longer than a browser.
        let idle_limit = Duration::try_from_secs_f64(hub.config().ws_idle_timeout_s);
        let attended = Outbox::open(
            &Arc::new(Paces::default()),
            id,
            Arc::<Far>::clone(&far),
            Arc::<Far>::clone(&far),
            idle_limit.unwrap_or(Duration::MAX),
        );
        let conn = BrowserConn::new(attended.outbox().clone());
        // What the session tells from here on comes after the screen that is there.
        let mut shown = far.shown.lock().await;
        // An error leaves nothing behind in the hub.
        let joined = match hub.register_browser(id, &conn, Role::Admin, false).await {
            Ok(joined) => joined,
            Err(error) => {
                far.client.close().await;
                return Err(error.into());
            }
        };
        let tap = Tap {
            state: state.clone(),
            session_id: id.to_owned(),
            conn,
            _attended: attended,
        };
        // Nobody comes back with it: another tunnel is another one.
        if let (Some(store), Some(token)) = (hub.resume_store(), &joined.resume_token) {
            store
                .revoke(token)
                .await
                .map_err(crate::hub::HubError::from)?;
        }
        if let Some(screen) = joined.initial_snapshot.as_ref().map(screen_of) {
            shown.pass_on(&far.client, vec![screen]).await?;
        }
        drop(shown);
        // The one known may be of long ago.
        far.ask().await;
        log_info(&format!("pam_tunnel_started session_id={id}"));
        Ok(Self(tokio::spawn(async move {
            if let Err(error) = receive_input(&tap, &far.client, writable).await {
                log_warn(&format!(
                    "pam_tunnel_ended session_id={} error={error}",
                    tap.session_id
                ));
            }
            far.client.close().await;
        })))
    }
}

/// The bridge's place among the session's browsers, given up when dropped.
struct Tap {
    state: AppState,
    session_id: String,
    conn: BrowserConn,
    /// Sends what waits for as long as this lives.
    _attended: Attended,
}

impl Drop for Tap {
    fn drop(&mut self) {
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
            state.hub.prune_if_idle(&id);
        });
    }
}

/// The terminal on the relay, as its outbox sends to it.
struct Far {
    client: Client,
    shown: Mutex<Shown>,
    subject: String,
    state: AppState,
    session_id: String,
}

#[async_trait]
impl BrowserSocket for Far {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        let mut shown = self.shown.lock().await;
        let texts = shown.read(payload);
        let sent = shown.pass_on(&self.client, texts).await;
        sent.map_err(|error| SocketError(error.to_string()))
    }

    async fn close(&self, _code: u16, _reason: &str) -> Result<(), SocketError> {
        self.client.close().await;
        Ok(())
    }

    fn principal(&self) -> Option<PrincipalRef> {
        Some(PrincipalRef::Name(self.subject.clone()))
    }
}

#[async_trait]
impl Screens for Far {
    /// None: the last one may be older than what was dropped.
    async fn last(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn ask(&self) {
        self.shown.lock().await.is_behind = true;
        self.state.hub.request_snapshot(&self.session_id).await;
    }
}

/// What the far terminal is to be sent. A session may tell its output, or only
/// its screens; those of one that does are drawn already.
struct Shown {
    reader: FrameReader,
    has_output: bool,
    /// Whether the next screen is to be drawn even so: there was output before
    /// the bridge came, or some was dropped.
    is_behind: bool,
}

impl Shown {
    fn new(max_bytes: usize) -> Self {
        Self {
            reader: FrameReader::new(max_bytes),
            has_output: false,
            is_behind: true,
        }
    }

    /// What `payload`, which the hub sends to a browser, shows.
    fn read(&mut self, payload: &str) -> Vec<String> {
        let chunks = self.reader.read(payload).unwrap_or_default();
        chunks.into_iter().map(|chunk| self.draw(chunk)).collect()
    }

    /// Sends `texts`. It is borrowed so that nobody else sends meanwhile.
    async fn pass_on(&mut self, client: &Client, texts: Vec<String>) -> Result<(), ClientError> {
        for text in texts.iter().filter(|text| !text.is_empty()) {
            client.send_data(text.as_bytes(), CHANNEL_DATA).await?;
        }
        Ok(())
    }

    /// What `chunk` shows, which is nothing if it is for browsers.
    fn draw(&mut self, chunk: Chunk) -> String {
        match chunk {
            Chunk::Data(data) => {
                self.has_output = true;
                data
            }
            Chunk::Control(frame) => {
                if frame.get("type").and_then(Value::as_str) != Some("snapshot")
                    || (self.has_output && !self.is_behind)
                {
                    return String::new();
                }
                self.is_behind = false;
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
        let mut shown = Shown::new(1024);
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
        let mut shown = Shown::new(1024);
        assert_eq!(shown.draw(Chunk::Data("late".to_owned())), "late");
        let first = shown.draw(snapshot("early late", json!({})));
        assert_eq!(first, "\x1b[H\x1b[2Jearly late");
        assert_eq!(shown.draw(snapshot("early late", json!({}))), "");

        let presence = object_of(&json!({"type": "presence", "screen": "x"}));
        assert_eq!(Shown::new(1024).draw(Chunk::Control(presence)), "");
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
