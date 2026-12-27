// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The state of one `uterm inspect` run: what is sent to the tunnel, and what
//! the browser's actions do to the gate. The reverse proxy itself is in
//! `proxy_server`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{Map, Value};

use super::client::{Client, TunnelEnded};
use super::intercept::{parse_action_headers, Action, Decision, InterceptGate};
use super::protocol::{decode_frame, CHANNEL_DATA, CHANNEL_HTTP};
use super::proxy_server::ProxyLimits;
use crate::pycompat::{dumps_map, loads, DumpsOptions};

/// Where request and response log lines go besides the tunnel.
pub type LogSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Errors from the inspection proxy.
#[derive(Debug, thiserror::Error)]
pub enum InspectError {
    /// The target port is zero.
    #[error("target port must be between 1 and 65535")]
    InvalidPort,
    /// A proxy limit is zero or oversized.
    #[error("invalid proxy limit: {0}")]
    InvalidLimit(&'static str),
    /// The upstream HTTP client cannot be built.
    #[error("cannot build the upstream client: {0}")]
    Upstream(String),
    /// The listener keeps failing.
    #[error("cannot accept connections: {0}")]
    Accept(#[from] std::io::Error),
    /// The tunnel ended.
    #[error(transparent)]
    Lost(#[from] TunnelEnded),
}

fn object(text: &[u8]) -> Option<Map<String, Value>> {
    match loads(std::str::from_utf8(text).ok()?) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn action_object(is_text: bool, data: &[u8]) -> Option<Map<String, Value>> {
    if is_text {
        return object(data);
    }
    let frame = decode_frame(data).ok()?;
    if frame.channel != CHANNEL_HTTP {
        return None;
    }
    object(&frame.payload)
}

enum Command<'a> {
    Decide(&'a str, Decision),
    Intercept(bool),
    Inspect(bool),
}

fn command(msg: &Map<String, Value>) -> Option<Command<'_>> {
    match msg.get("type")?.as_str()? {
        "http_intercept_toggle" => Some(Command::Intercept(msg.get("enabled")?.as_bool()?)),
        "http_inspect_toggle" => Some(Command::Inspect(msg.get("enabled")?.as_bool()?)),
        "http_action" => {
            let id = msg.get("id")?.as_str().filter(|s| !s.is_empty())?;
            let decision = match msg.get("action")?.as_str()? {
                "forward" => Action::Forward.into(),
                "drop" => Action::Drop.into(),
                "modify" => {
                    let body = match msg.get("body_b64") {
                        Some(encoded) => Some(STANDARD.decode(encoded.as_str()?).ok()?),
                        None => None,
                    };
                    let headers = match msg.get("headers") {
                        Some(value) => {
                            let raw = value.as_object()?;
                            if !raw.values().all(Value::is_string) {
                                return None;
                            }
                            Some(parse_action_headers(raw))
                        }
                        None => None,
                    };
                    Decision {
                        action: Action::Modify,
                        headers,
                        body,
                    }
                }
                _ => return None,
            };
            Some(Command::Decide(id, decision))
        }
        _ => None,
    }
}

/// A validated action, sent as text or in a binary HTTP-channel frame.
#[must_use]
pub fn decode_action_message(is_text: bool, data: &[u8]) -> Option<Map<String, Value>> {
    let msg = action_object(is_text, data)?;
    command(&msg)?;
    Some(msg)
}

pub(super) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Shared by the reverse proxy and the action receiver.
pub struct InspectSession {
    pub(super) client: Arc<Client>,
    pub(super) gate: Arc<InterceptGate>,
    pub(super) target_port: u16,
    pub(super) limits: ProxyLimits,
    pub(super) upstream: reqwest::Client,
    log: LogSink,
    requests: AtomicU64,
}

impl InspectSession {
    /// A session proxying to `127.0.0.1:target_port`.
    ///
    /// # Errors
    ///
    /// [`InspectError`] for port zero or an invalid limit.
    pub fn new(
        client: Arc<Client>,
        gate: Arc<InterceptGate>,
        target_port: u16,
        limits: ProxyLimits,
        log: LogSink,
    ) -> Result<Self, InspectError> {
        if target_port == 0 {
            return Err(InspectError::InvalidPort);
        }
        let upstream = limits.validate()?.upstream_client()?;
        Ok(Self {
            client,
            gate,
            target_port,
            limits,
            upstream,
            log,
            requests: AtomicU64::new(0),
        })
    }

    /// The next request id: `r1`, `r2`, ...
    pub(super) fn next_rid(&self) -> String {
        format!("r{}", self.requests.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// Sends an object on the HTTP channel, best effort as in the reference.
    pub(super) async fn send_http(&self, event: &Map<String, Value>, style: DumpsOptions) {
        let payload = dumps_map(event, &style);
        let _ = self
            .client
            .send_data(payload.as_bytes(), CHANNEL_HTTP)
            .await;
    }

    /// Writes a log line to the sink and to the shared terminal.
    pub(super) async fn log_line(&self, line: &str) {
        (self.log)(line);
        let _ = self
            .client
            .send_data(format!("{line}\n").as_bytes(), CHANNEL_DATA)
            .await;
    }

    /// Tells viewers how inspection and interception are set.
    pub async fn broadcast_state(&self) {
        let mut state = Map::new();
        state.insert("type".to_owned(), "http_intercept_state".into());
        state.insert("enabled".to_owned(), self.gate.enabled().into());
        state.insert(
            "inspect_enabled".to_owned(),
            self.gate.inspect_enabled().into(),
        );
        state.insert("timeout_s".to_owned(), self.gate.timeout_s().into());
        state.insert(
            "timeout_action".to_owned(),
            self.gate.timeout_action().name().into(),
        );
        self.send_http(&state, DumpsOptions::PYTHON_DEFAULT).await;
    }

    /// Applies one action. Malformed messages leave all pending requests alone.
    pub async fn dispatch_action(&self, msg: &Map<String, Value>) {
        match command(msg) {
            Some(Command::Decide(id, decision)) => {
                if !self.gate.resolve(id, decision) {
                    provide_telemetry::get_logger(Some("uterm.tunnelclient"))
                        .warn("intercept_unknown_id");
                }
            }
            Some(Command::Intercept(enabled)) => {
                self.gate.set_enabled(enabled);
                if !enabled {
                    self.gate.cancel_all(Action::Forward);
                }
                self.broadcast_state().await;
            }
            Some(Command::Inspect(enabled)) => {
                self.gate.set_inspect_enabled(enabled);
                if !enabled {
                    self.gate.cancel_all(Action::Forward);
                    self.gate.set_enabled(false);
                }
                self.broadcast_state().await;
            }
            None => {}
        }
    }

    /// Applies actions until the tunnel ends, then releases every waiter.
    pub async fn receive_actions(&self) {
        while let Ok((is_text, data)) = self.client.recv_message().await {
            if let Some(msg) = action_object(is_text, &data) {
                self.dispatch_action(&msg).await;
            }
        }
        self.gate.cancel_all(Action::Forward);
    }
}
