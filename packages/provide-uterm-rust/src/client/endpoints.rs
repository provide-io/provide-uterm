// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One method per server endpoint.

use std::time::Duration;

use reqwest::Method;
use serde_json::{Map, Value};

use super::hijack::{safe_id, session_path, Call};
use super::{ClientError, HijackClient};

const DEFAULT_LEASE_S: u32 = 90;
const DEFAULT_SNAPSHOT_WAIT_MS: u32 = 1500;
const DEFAULT_SESSION_EVENTS: u32 = 100;
/// Added to a long poll's own wait for the network around it.
const WATCH_MARGIN: Duration = Duration::from_secs(5);

type Object = Map<String, Value>;

/// Options for [`HijackClient::acquire`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquireOptions {
    /// Display label of the holder (default `operator`).
    pub owner: String,
    /// Lease duration in seconds (default 90).
    pub lease_s: u32,
}

impl Default for AcquireOptions {
    fn default() -> Self {
        Self {
            owner: "operator".to_owned(),
            lease_s: DEFAULT_LEASE_S,
        }
    }
}

/// Options for [`HijackClient::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendOptions {
    /// Only send while this prompt is on screen.
    pub expect_prompt_id: Option<String>,
    /// Only send while the screen matches this pattern.
    pub expect_regex: Option<String>,
    /// How long the server waits for the expectation (default 2000).
    pub timeout_ms: u32,
    /// How often the server checks it (default 120).
    pub poll_interval_ms: u32,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            expect_prompt_id: None,
            expect_regex: None,
            timeout_ms: 2000,
            poll_interval_ms: 120,
        }
    }
}

/// Options for [`HijackClient::events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventsOptions {
    /// Only events after this sequence number (default 0).
    pub after_seq: u64,
    /// Most events to return (default 200).
    pub limit: u32,
}

impl Default for EventsOptions {
    fn default() -> Self {
        Self {
            after_seq: 0,
            limit: 200,
        }
    }
}

/// Options for [`HijackClient::watch_session_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchOptions {
    /// Comma-separated event types to return.
    pub event_types: Option<String>,
    /// Pattern an event must match.
    pub pattern: Option<String>,
    /// How long the server holds the poll open (default 5000).
    pub timeout_ms: u32,
    /// Most events to return (default 50).
    pub max_events: u32,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            event_types: None,
            pattern: None,
            timeout_ms: 5000,
            max_events: 50,
        }
    }
}

/// Options for [`HijackClient::quick_connect`].
#[derive(Debug, Clone, Default)]
pub struct QuickConnectOptions {
    /// Name shown for the session.
    pub display_name: Option<String>,
    /// Connector settings, merged into the request body.
    pub config: Object,
}

/// Fields to set with [`HijackClient::update_previous_session`]; an absent one
/// keeps its value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviousSessionUpdate {
    /// The new owner.
    pub owner: Option<String>,
    /// The new visibility.
    pub visibility: Option<String>,
}

fn get(path: String) -> Call {
    Call {
        path,
        ..Call::default()
    }
}

fn post(path: String, body: Option<Object>) -> Call {
    Call {
        method: Method::POST,
        path,
        body,
        ..Call::default()
    }
}

/// An object body from its fields, leaving out the absent ones.
fn fields<const N: usize>(entries: [(&str, Option<Value>); N]) -> Object {
    entries
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .collect()
}

// Every method fails the same way, so the section is written once here.
//
// `ClientError::InvalidId` / `InvalidParameter` before anything is sent,
// `Api` when the server refuses, `Transport` when no response arrives.
#[allow(clippy::missing_errors_doc)] // documented on `ClientError`.
impl HijackClient {
    async fn worker_post(
        &self,
        worker_id: &str,
        action: &str,
        body: Option<Object>,
    ) -> Result<Object, ClientError> {
        let path = self.worker_path(worker_id)?;
        self.call_object(post(format!("{path}/{action}"), body))
            .await
    }

    async fn hijack_post(
        &self,
        worker_id: &str,
        hijack_id: &str,
        action: &str,
        body: Option<Object>,
    ) -> Result<Object, ClientError> {
        let path = self.hijack_path(worker_id, hijack_id)?;
        self.call_object(post(format!("{path}/{action}"), body))
            .await
    }

    async fn session_post(
        &self,
        session_id: &str,
        action: &str,
        body: Option<Object>,
    ) -> Result<Object, ClientError> {
        let path = session_path(session_id)?;
        self.call_object(post(format!("{path}/{action}"), body))
            .await
    }

    /// Acquires a lease on a worker. The answer carries its `hijack_id`.
    pub async fn acquire(
        &self,
        worker_id: &str,
        options: &AcquireOptions,
    ) -> Result<Object, ClientError> {
        let body = fields([
            ("owner", Some(options.owner.as_str().into())),
            ("lease_s", Some(options.lease_s.into())),
        ]);
        self.worker_post(worker_id, "hijack/acquire", Some(body))
            .await
    }

    /// Extends a lease (default 90 seconds).
    pub async fn heartbeat(
        &self,
        worker_id: &str,
        hijack_id: &str,
        lease_s: Option<u32>,
    ) -> Result<Object, ClientError> {
        let lease = lease_s.unwrap_or(DEFAULT_LEASE_S);
        let body = fields([("lease_s", Some(lease.into()))]);
        self.hijack_post(worker_id, hijack_id, "heartbeat", Some(body))
            .await
    }

    /// Types keystrokes, optionally only once an expectation holds.
    ///
    /// # Errors
    ///
    /// Among others [`ClientError::NotTyped`] when a server with an input
    /// policy holds them back.
    pub async fn send(
        &self,
        worker_id: &str,
        hijack_id: &str,
        keys: &str,
        options: &SendOptions,
    ) -> Result<Object, ClientError> {
        let text = |value: &Option<String>| value.as_deref().map(Value::from);
        let body = fields([
            ("keys", Some(keys.into())),
            ("timeout_ms", Some(options.timeout_ms.into())),
            ("poll_interval_ms", Some(options.poll_interval_ms.into())),
            ("expect_prompt_id", text(&options.expect_prompt_id)),
            ("expect_regex", text(&options.expect_regex)),
        ]);
        let answer = self
            .hijack_post(worker_id, hijack_id, "send", Some(body))
            .await?;
        if answer.get("ok") == Some(&Value::Bool(false)) {
            let body = Value::Object(answer);
            return Err(ClientError::NotTyped { body });
        }
        Ok(answer)
    }

    /// Lets the paused worker run one loop iteration.
    pub async fn step(&self, worker_id: &str, hijack_id: &str) -> Result<Object, ClientError> {
        self.hijack_post(worker_id, hijack_id, "step", None).await
    }

    /// Ends the hijack and resumes the worker.
    pub async fn release(&self, worker_id: &str, hijack_id: &str) -> Result<Object, ClientError> {
        self.hijack_post(worker_id, hijack_id, "release", None)
            .await
    }

    /// Reads the screen, waiting up to `wait_ms` (default 1500) for a fresh
    /// one.
    pub async fn snapshot(
        &self,
        worker_id: &str,
        hijack_id: &str,
        wait_ms: Option<u32>,
    ) -> Result<Object, ClientError> {
        let mut call = get(self.hijack_path(worker_id, hijack_id)? + "/snapshot");
        let wait = wait_ms.unwrap_or(DEFAULT_SNAPSHOT_WAIT_MS);
        call.query.push(("wait_ms", wait.to_string()));
        self.call_object(call).await
    }

    /// Reads the events of a hijacked worker.
    pub async fn events(
        &self,
        worker_id: &str,
        hijack_id: &str,
        options: &EventsOptions,
    ) -> Result<Object, ClientError> {
        let mut call = get(self.hijack_path(worker_id, hijack_id)? + "/events");
        call.query = vec![
            ("after_seq", options.after_seq.to_string()),
            ("limit", options.limit.to_string()),
        ];
        self.call_object(call).await
    }

    /// Reads a screenshot of a graphical target.
    pub async fn gui_screenshot(
        &self,
        worker_id: &str,
        hijack_id: &str,
    ) -> Result<Object, ClientError> {
        let path = self.hijack_path(worker_id, hijack_id)?;
        self.call_object(get(path + "/gui/screenshot")).await
    }

    /// Clicks `button` (`left`, `middle` or `right`) at a point.
    pub async fn gui_click(
        &self,
        worker_id: &str,
        hijack_id: &str,
        (x, y): (i64, i64),
        button: &str,
    ) -> Result<Object, ClientError> {
        let body = fields([
            ("x", Some(x.into())),
            ("y", Some(y.into())),
            ("button", Some(button.into())),
        ]);
        self.hijack_post(worker_id, hijack_id, "gui/click", Some(body))
            .await
    }

    /// Types text into a graphical target.
    pub async fn gui_type(
        &self,
        worker_id: &str,
        hijack_id: &str,
        text: &str,
    ) -> Result<Object, ClientError> {
        let body = fields([("text", Some(text.into()))]);
        self.hijack_post(worker_id, hijack_id, "gui/type", Some(body))
            .await
    }

    /// Presses a named key in a graphical target.
    pub async fn gui_key(
        &self,
        worker_id: &str,
        hijack_id: &str,
        key_name: &str,
    ) -> Result<Object, ClientError> {
        let body = fields([("key_name", Some(key_name.into()))]);
        self.hijack_post(worker_id, hijack_id, "gui/key", Some(body))
            .await
    }

    /// Drags from one point to another.
    pub async fn gui_drag(
        &self,
        worker_id: &str,
        hijack_id: &str,
        (start_x, start_y): (i64, i64),
        (end_x, end_y): (i64, i64),
    ) -> Result<Object, ClientError> {
        let body = fields([
            ("start_x", Some(start_x.into())),
            ("start_y", Some(start_y.into())),
            ("end_x", Some(end_x.into())),
            ("end_y", Some(end_y.into())),
        ]);
        self.hijack_post(worker_id, hijack_id, "gui/drag", Some(body))
            .await
    }

    /// Sets a worker's input mode, `hijack` or `open`.
    pub async fn set_input_mode(&self, worker_id: &str, mode: &str) -> Result<Object, ClientError> {
        let body = fields([("input_mode", Some(mode.into()))]);
        self.worker_post(worker_id, "input_mode", Some(body)).await
    }

    /// Drops a worker's WebSocket.
    pub async fn disconnect_worker(&self, worker_id: &str) -> Result<Object, ClientError> {
        self.worker_post(worker_id, "disconnect_worker", None).await
    }

    /// Reads the server's health.
    pub async fn health(&self) -> Result<Object, ClientError> {
        self.call_object(get("/api/health".into())).await
    }

    /// Lists the sessions, a JSON array.
    pub async fn list_sessions(&self) -> Result<Value, ClientError> {
        self.call(get("/api/sessions".into())).await
    }

    /// Reads one session's status.
    pub async fn get_session(&self, session_id: &str) -> Result<Object, ClientError> {
        self.call_object(get(session_path(session_id)?)).await
    }

    /// Reads a session's screen.
    pub async fn session_snapshot(&self, session_id: &str) -> Result<Value, ClientError> {
        self.call(get(session_path(session_id)? + "/snapshot"))
            .await
    }

    /// Reads a session's latest events (at most 100 by default).
    pub async fn session_events(
        &self,
        session_id: &str,
        limit: Option<u32>,
    ) -> Result<Value, ClientError> {
        let mut call = get(session_path(session_id)? + "/events");
        let limit = limit.unwrap_or(DEFAULT_SESSION_EVENTS);
        call.query.push(("limit", limit.to_string()));
        self.call(call).await
    }

    /// Long-polls a session's events. The request deadline is the server's
    /// wait plus five seconds.
    pub async fn watch_session_events(
        &self,
        session_id: &str,
        options: &WatchOptions,
    ) -> Result<Value, ClientError> {
        let mut call = get(session_path(session_id)? + "/events/watch");
        call.query = vec![
            ("timeout_ms", options.timeout_ms.to_string()),
            ("max_events", options.max_events.to_string()),
        ];
        let filters = [
            ("event_types", &options.event_types),
            ("pattern", &options.pattern),
        ];
        call.query.extend(
            filters
                .into_iter()
                .filter_map(|(k, v)| Some((k, v.clone()?))),
        );
        call.timeout = Some(Duration::from_millis(options.timeout_ms.into()) + WATCH_MARGIN);
        self.call(call).await
    }

    /// Lists the ended capture sessions the caller may read, newest first.
    pub async fn list_previous_sessions(&self) -> Result<Value, ClientError> {
        self.call(get("/api/previous-sessions".into())).await
    }

    /// Reads one ended capture session with its last screen and scrollback.
    pub async fn get_previous_session(&self, session_id: &str) -> Result<Value, ClientError> {
        self.call(get(previous_session_path(session_id)?)).await
    }

    /// Sets an ended capture session's owner or visibility; admins only.
    pub async fn update_previous_session(
        &self,
        session_id: &str,
        update: &PreviousSessionUpdate,
    ) -> Result<Value, ClientError> {
        let text = |value: &Option<String>| value.as_deref().map(Value::from);
        self.call(Call {
            method: Method::PATCH,
            path: previous_session_path(session_id)?,
            body: Some(fields([
                ("owner", text(&update.owner)),
                ("visibility", text(&update.visibility)),
            ])),
            ..Call::default()
        })
        .await
    }

    /// Sets a session's input mode, `hijack` or `open`.
    pub async fn set_session_mode(
        &self,
        session_id: &str,
        mode: &str,
    ) -> Result<Object, ClientError> {
        let body = fields([("input_mode", Some(mode.into()))]);
        self.session_post(session_id, "mode", Some(body)).await
    }

    /// Starts a session.
    pub async fn connect_session(&self, session_id: &str) -> Result<Object, ClientError> {
        self.session_post(session_id, "connect", None).await
    }

    /// Stops a session.
    pub async fn disconnect_session(&self, session_id: &str) -> Result<Object, ClientError> {
        self.session_post(session_id, "disconnect", None).await
    }

    /// Creates an ephemeral session on a connector.
    pub async fn quick_connect(
        &self,
        connector_type: &str,
        options: &QuickConnectOptions,
    ) -> Result<Object, ClientError> {
        let mut body = fields([
            ("connector_type", Some(connector_type.into())),
            (
                "display_name",
                options.display_name.as_deref().map(Value::from),
            ),
        ]);
        body.extend(options.config.clone());
        self.call_object(post("/api/connect".into(), Some(body)))
            .await
    }

    /// Posts to an API path no other method covers. The path must be absolute
    /// and free of dot segments.
    pub async fn post(&self, path: &str, body: Option<Object>) -> Result<Value, ClientError> {
        self.call(post(path.to_owned(), body)).await
    }
}

fn previous_session_path(session_id: &str) -> Result<String, ClientError> {
    Ok(format!(
        "/api/previous-sessions/{}",
        safe_id(session_id, "session_id")?
    ))
}
