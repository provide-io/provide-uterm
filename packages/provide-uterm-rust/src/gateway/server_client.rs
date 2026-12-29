// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an SSH gateway asks of the server, each time with a new pass.
//!
//! The design is `docs/decisions/ard-ssh-gateway-login.md`.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use futures_util::{Sink, Stream};
use provide_telemetry::get_logger;
use reqwest::Method;
use serde_json::Value;
use thiserror::Error;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, AUTHORIZATION};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{connect_async_tls_with_config, Connector};

use super::ask::{NoAnswer, Server, ServerAddressError};
use super::LOGGER;
use crate::client::wsconn::ClientStream;
use crate::hub::Clock;
use crate::serverauth::gateway_pass::{is_gateway_id, Door, GatewaySigner, PassToMake, KEYS_PAGE};

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Why a gateway cannot speak for itself at a server.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GatewayServerError {
    /// No server takes the id.
    #[error("a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -")]
    Id,
    /// The server cannot be asked.
    #[error(transparent)]
    Server(#[from] ServerAddressError),
}

/// Why nobody is let in now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The server could not be asked, or what it said is no answer.
    NoAnswer,
    /// The server has no doors for a gateway, as a Worker at the edge has none.
    NoSshLogin,
    /// The server does not let this person in, or no longer.
    NotLetIn,
    /// The session is not for this person.
    NotOpened,
}

/// The status of a server that has no such door.
const NOT_FOUND: u16 = 404;

impl From<NoAnswer> for Refusal {
    fn from(_: NoAnswer) -> Self {
        Self::NoAnswer
    }
}

/// Somebody at the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Visitor {
    /// The key they hold.
    pub(super) fingerprint: String,
    /// Where they are.
    pub(super) address: String,
}

/// A session that somebody may open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenSession {
    pub(super) id: String,
    pub(super) name: String,
}

/// Whom a key stands for, as the server says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Person {
    pub(super) subject: String,
    pub(super) role: String,
    pub(super) sessions: Vec<OpenSession>,
}

impl Person {
    fn from_answer(answer: &Value) -> Option<Self> {
        let text = |value: &Value, name: &str| Some(value.get(name)?.as_str()?.to_owned());
        let sessions = answer.get("sessions")?.as_array()?;
        let sessions = sessions.iter().map(|row| {
            Some(OpenSession {
                id: text(row, "session_id")?,
                name: text(row, "display_name")?,
            })
        });
        Some(Self {
            subject: text(answer, "subject")?,
            role: text(answer, "role")?,
            sessions: sessions.collect::<Option<_>>()?,
        })
    }
}

/// What a visit asks of a server.
pub(super) trait Doors: Send + Sync {
    /// The terminal socket of a session.
    type Socket: Stream<Item = Result<Message, WsError>>
        + Sink<Message, Error = WsError>
        + Send
        + Unpin;

    /// Who the holder of the key is, and what they may open.
    fn person(&self, visitor: &Visitor) -> impl Future<Output = Result<Person, Refusal>> + Send;

    /// Opens a session for the holder of the key.
    fn open(
        &self,
        visitor: &Visitor,
        session_id: &str,
    ) -> impl Future<Output = Result<Self::Socket, Refusal>> + Send;
}

/// The server, asked in the name of one gateway.
pub(super) struct ServerClient {
    server: Server,
    gateway_id: String,
    signer: GatewaySigner,
    clock: Arc<dyn Clock>,
}

impl ServerClient {
    pub(super) fn new(
        url: &str,
        gateway_id: &str,
        signer: GatewaySigner,
        ca: Option<&Path>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, GatewayServerError> {
        if !is_gateway_id(gateway_id) {
            return Err(GatewayServerError::Id);
        }
        Ok(Self {
            server: Server::new(url, ca)?,
            gateway_id: gateway_id.to_owned(),
            signer,
            clock,
        })
    }

    #[cfg(test)]
    pub(super) fn waiting(mut self, timeout: std::time::Duration) -> Self {
        self.server = self.server.waiting(timeout);
        self
    }

    /// The address of the server, as it is asked.
    pub(super) fn url(&self) -> &str {
        &self.server.base
    }

    /// Where a person registers a key.
    pub(super) fn keys_page(&self) -> String {
        format!("{}{KEYS_PAGE}", self.server.base)
    }

    fn pass(
        &self,
        door: Door,
        visitor: &Visitor,
        session_id: Option<&str>,
    ) -> Result<String, NoAnswer> {
        let pass = PassToMake {
            gateway: &self.gateway_id,
            audience: &self.server.origin,
            door,
            fingerprint: &visitor.fingerprint,
            address: &visitor.address,
            session_id,
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let now = self.clock.wall() as u64;
        self.signer.make_pass(&pass, now).map_err(|_| NoAnswer)
    }

    /// Whether the key opens anything.
    pub(super) async fn is_known(&self, visitor: &Visitor) -> Result<bool, Refusal> {
        let pass = self.pass(Door::Key, visitor, None)?;
        let asked = self
            .server
            .ask(Method::POST, "/api/gateway/key", &pass, None);
        let (status, answer) = asked.await?;
        if status == NOT_FOUND {
            return Err(Refusal::NoSshLogin);
        }
        let known = answer.get("known").and_then(Value::as_bool);
        known.filter(|_| status == 200).ok_or_else(|| {
            // A 401 here is about this gateway, not about the key.
            let log = get_logger(Some(LOGGER));
            log.warn(&format!("gateway_key_not_checked status={status}"));
            Refusal::NoAnswer
        })
    }

    async fn dial(&self, url: &str, pass: &str) -> Result<ClientStream, Refusal> {
        let log = |message: String| {
            get_logger(Some(LOGGER)).warn(&message);
            Refusal::NoAnswer
        };
        let failed = |error: &str| log(format!("gateway_no_terminal error={error}"));
        let mut request = url.into_client_request().map_err(|_| failed("address"))?;
        let pass = HeaderValue::from_str(pass).map_err(|_| failed("pass"))?;
        request.headers_mut().insert(AUTHORIZATION, pass);
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME_BYTES))
            .max_frame_size(Some(MAX_FRAME_BYTES));
        let connector = if url.starts_with("wss:") {
            Connector::Rustls(Arc::clone(&self.server.tls))
        } else {
            Connector::Plain
        };
        let dial = connect_async_tls_with_config(request, Some(config), true, Some(connector));
        match tokio::time::timeout(self.server.timeout(), dial).await {
            Ok(Ok((socket, _))) => Ok(socket),
            Ok(Err(WsError::Http(answer))) => Err(match answer.status().as_u16() {
                401 => Refusal::NotLetIn,
                403 => Refusal::NotOpened,
                status => log(format!("gateway_terminal_refused status={status}")),
            }),
            Ok(Err(_)) => Err(failed("connection")),
            Err(_) => Err(failed("timeout")),
        }
    }
}

impl Doors for ServerClient {
    type Socket = ClientStream;

    async fn person(&self, visitor: &Visitor) -> Result<Person, Refusal> {
        let pass = self.pass(Door::Sessions, visitor, None)?;
        let asked = self
            .server
            .ask(Method::GET, "/api/gateway/sessions", &pass, None);
        let (status, answer) = asked.await?;
        match status {
            401 => return Err(Refusal::NotLetIn),
            NOT_FOUND => return Err(Refusal::NoSshLogin),
            _ => {}
        }
        let person = Person::from_answer(&answer).filter(|_| status == 200);
        person.ok_or_else(|| {
            let log = get_logger(Some(LOGGER));
            log.warn(&format!("gateway_sessions_not_told status={status}"));
            Refusal::NoAnswer
        })
    }

    async fn open(&self, visitor: &Visitor, session_id: &str) -> Result<ClientStream, Refusal> {
        let pass = self.pass(Door::Open, visitor, Some(session_id))?;
        // http and https become ws and wss.
        let rest = self.server.base.strip_prefix("http").unwrap_or_default();
        let url = format!("ws{rest}/ws/browser/{session_id}/term");
        self.dial(&url, &pass).await
    }
}

#[cfg(test)]
#[path = "server_client_tests.rs"]
mod tests;
