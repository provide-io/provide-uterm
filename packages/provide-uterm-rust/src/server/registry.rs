// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the server needs from the parts it does not contain: the session
//! registry and the webhook manager.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use super::models::{SessionAnnotation, SessionListItem, SessionStatus, WatchParams};
use crate::hub::{BrowserConn, PolicyGateError};
use crate::serverconfig::SessionDefinition;

/// Why the registry refused. [`ApiError::from_registry`](super::ApiError::from_registry)
/// turns it into an answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// The payload is no session definition (422). The message is shown to the
    /// caller, so it must hold no secret.
    #[error("{0}")]
    Invalid(String),
    /// The change contradicts what exists, such as a taken id (409).
    #[error("{0}")]
    Conflict(String),
    /// The connector's target is off limits (422).
    #[error("{0}")]
    EgressBlocked(String),
    /// There is no such session (404).
    #[error("session not found")]
    NotFound,
    /// As many watch the session as may (429).
    #[error("too many watchers of this session")]
    TooManyWatchers,
    /// Nobody could say what must be hidden from the caller, so nothing can be
    /// shown (503). The cause is logged and never sent.
    #[error("output policy unavailable")]
    PolicyUnavailable(#[from] PolicyGateError),
    /// Anything else (500). The message is logged and never sent.
    #[error("{0}")]
    Internal(String),
}

/// A registry call's outcome.
pub type RegistryResult<T> = Result<T, RegistryError>;

/// Hears what becomes of the sessions. Called at once and inline, so it must
/// not block.
pub trait SessionListener: Send + Sync {
    /// There is a session of this id, and there was none before.
    fn created(&self, session_id: &str);
    /// The session has other settings now, or is gone.
    fn changed(&self, session_id: &str);
}

/// The sessions a server hosts. The `cli` module implements it over real
/// connectors; [`MemoryRegistry`](super::MemoryRegistry) is for tests.
///
/// The registry decides nothing about who may do what: the routes authorize
/// against [`SessionRegistry::definition`] first. Its futures may be dropped at
/// any await point, when a client hangs up.
#[async_trait]
pub trait SessionRegistry: Send + Sync {
    /// A session's definition.
    async fn definition(&self, session_id: &str) -> Option<Arc<SessionDefinition>>;

    /// Every session, in the order they were created.
    async fn list(&self) -> Vec<SessionListItem>;

    /// Has `listener` told of every session that is made, changed or removed
    /// from now on, whoever does it. The server calls this once.
    fn listen(&self, listener: Arc<dyn SessionListener>);

    /// How many sessions there are.
    async fn count(&self) -> usize {
        self.list().await.len()
    }

    /// A session's status.
    async fn status(&self, session_id: &str) -> RegistryResult<SessionStatus>;

    /// Creates a session from a definition document.
    async fn create(&self, payload: Map<String, Value>) -> RegistryResult<SessionStatus>;

    /// Creates a session the server itself made up, such as the placeholder of
    /// an inbound tunnel: its target is not checked against the egress rules.
    async fn create_internal(&self, payload: Map<String, Value>) -> RegistryResult<SessionStatus>;

    /// Changes some settings of a session.
    async fn update(
        &self,
        session_id: &str,
        changes: Map<String, Value>,
    ) -> RegistryResult<SessionStatus>;

    /// Stops and removes a session. One that does not exist is fine.
    async fn delete(&self, session_id: &str) -> RegistryResult<()>;

    /// Connects a session.
    async fn start(&self, session_id: &str) -> RegistryResult<SessionStatus>;

    /// Disconnects a session.
    async fn stop(&self, session_id: &str) -> RegistryResult<SessionStatus>;

    /// Disconnects a session and connects it again.
    async fn restart(&self, session_id: &str) -> RegistryResult<SessionStatus>;

    /// Sets who may type: `open` or `hijack`.
    async fn set_mode(&self, session_id: &str, mode: &str) -> RegistryResult<SessionStatus>;

    /// Clears a session's screen.
    async fn clear(&self, session_id: &str) -> RegistryResult<SessionStatus>;

    /// What the connector makes of the screen.
    async fn analyze(&self, session_id: &str) -> RegistryResult<Map<String, Value>>;

    /// The last screen, if there has been one.
    async fn last_snapshot(&self, session_id: &str) -> RegistryResult<Option<Map<String, Value>>>;

    /// The last `limit` events, oldest first, as they are stored: the server
    /// hides from its caller what the output policy says.
    async fn events(
        &self,
        session_id: &str,
        limit: usize,
    ) -> RegistryResult<Vec<Map<String, Value>>>;

    /// Waits for events. They have to be read as `params.reader`, which
    /// [`TermHub::read_events`](crate::hub::TermHub::read_events) does.
    async fn watch_events(
        &self,
        session_id: &str,
        params: WatchParams,
    ) -> RegistryResult<Map<String, Value>>;

    /// Observe accepted external output. None marks the end of the connection.
    fn external_output(
        &self,
        _id: &str,
        _frame: Option<&serde_json::Map<String, serde_json::Value>>,
    ) {
    }
    /// Writes out what a session's recording still buffers, so that whoever reads
    /// it next finds all of it. Nothing to do for a session that is not
    /// recording.
    async fn flush_recording(&self, session_id: &str) -> RegistryResult<()>;

    /// Notes that the agent of a tunnel session came or went, which makes the
    /// session running or stopped. A tunnel without a session is fine.
    async fn set_tunnel_connected(&self, session_id: &str, connected: bool) -> RegistryResult<()>;

    /// Puts a note on a session's timeline, returning its time and sequence
    /// number.
    async fn annotate(
        &self,
        session_id: &str,
        annotation: SessionAnnotation,
    ) -> RegistryResult<(f64, u64)>;
}

/// Why a webhook was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebhookRejected {
    /// What was sent makes no webhook (422). The message is shown to the
    /// caller.
    #[error("{0}")]
    Invalid(String),
    /// As many watch the session as may, and a webhook is a watcher (429).
    #[error("too many watchers of this session")]
    TooManyWatchers,
    /// Nobody could say what must be hidden from the caller (503).
    #[error("output policy unavailable")]
    PolicyUnavailable(#[from] PolicyGateError),
}

/// A webhook to register.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebhookRequest {
    /// The session whose events it wants.
    pub session_id: String,
    /// Where they go.
    pub url: String,
    /// The event types wanted; empty for all.
    pub event_types: Vec<String>,
    /// A pattern the event's text must match.
    pub pattern: Option<String>,
    /// Signs the deliveries.
    pub secret: Option<crate::serverconfig::Secret>,
    /// Who registers it: the endpoint is sent the events as the output policy
    /// lets them see them, and the pattern matches that. `None` hides nothing.
    pub reader: Option<BrowserConn>,
}

/// The webhooks of the sessions. Without a manager their routes answer 503.
/// Webhook documents never hold the secret.
#[async_trait]
pub trait WebhookManager: Send + Sync {
    /// Whether deliveries may go to `url`.
    async fn validate_url(&self, url: &str) -> Result<(), WebhookRejected>;
    /// Whether `pattern` may be matched against events.
    ///
    /// # Errors
    ///
    /// When it may not.
    fn validate_pattern(&self, pattern: &str) -> Result<(), WebhookRejected>;
    /// Starts delivering, returning the webhook.
    async fn register(
        &self,
        request: WebhookRequest,
    ) -> Result<Map<String, Value>, WebhookRejected>;
    /// A session's webhooks.
    fn list(&self, session_id: &str) -> Vec<Map<String, Value>>;
    /// A webhook.
    fn get(&self, webhook_id: &str) -> Option<Map<String, Value>>;
    /// Stops delivering; `false` if there was no such webhook.
    async fn unregister(&self, webhook_id: &str) -> bool;
    /// Stops all of a session's deliveries, for one that is gone: whoever has
    /// its id next is somebody else.
    async fn forget_session(&self, session_id: &str);
}
