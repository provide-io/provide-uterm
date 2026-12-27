// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The bridge itself: validation, lifecycle, and what it does with its
//! worker. The connection lives in [`link`](super::link).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use percent_encoding::{utf8_percent_encode, CONTROLS};
use provide_telemetry::{get_logger, Logger};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::http::Uri;

use super::coerce::{safe_int, snapshot_frame};
use super::config::invalid;
use super::link::Stop;
use super::observer::Unobserved;
use super::{
    lock, BoxError, BridgeConfig, BridgeError, InputMode, MessageHandler, Observer, Session,
    TermEncoding, Worker, MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, PREFERRED_PROTOCOL_VERSION,
};
use crate::client::{timeout_in_range, wsconn, WsConnectError};
use crate::defaults;
use crate::serverconfig::MAX_SESSION_ID_BYTES;

const LOGGER: &str = "uterm.bridge.worker_link";

const MIN_WS_MESSAGE_BYTES: usize = 1024;
/// What the control-channel decoder buffers.
const MAX_WS_MESSAGE_BYTES: usize = 10 * 1024 * 1024;
const MIN_EVENT_DATA_CHARS: usize = 256;
const MAX_EVENT_DATA_CHARS: usize = 1024 * 1024;
const MAX_WORKER_ID_BYTES: usize = MAX_SESSION_ID_BYTES;
/// Longest resume token kept from the hub.
const MAX_RESUME_TOKEN_BYTES: usize = 4096;
/// Frames waiting for the socket. Terminal output past this is dropped.
const SEND_QUEUE_FRAMES: usize = 2000;
/// Waits between connection attempts; the last one repeats.
pub(super) const RECONNECT_BACKOFF: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

type Object = Map<String, Value>;

/// Converts a hub base URL to its WebSocket form and appends `path`.
pub(super) fn to_ws_url(manager_url: &str, path: &str) -> String {
    let base = manager_url.trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}{path}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}{path}")
    } else {
        format!("{base}{path}")
    }
}

/// Unix time in seconds.
pub(super) fn now_ts() -> f64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs_f64()
}

fn frame<const N: usize>(entries: [(&str, Value); N]) -> Object {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// One message waiting for the socket.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Outbound {
    /// Terminal output.
    Term(String),
    /// A control frame.
    Control(Object),
}

impl Outbound {
    /// The message as an observer sees it.
    pub(super) fn into_frame(self) -> Object {
        match self {
            Self::Term(data) => frame([("type", "term".into()), ("data", data.into())]),
            Self::Control(payload) => payload,
        }
    }
}

/// The ends of the queues a connection drains, kept across connections.
pub(super) struct Queues {
    pub(super) frames: mpsc::Receiver<Outbound>,
    /// Counts screen changes; an unseen one is due a snapshot.
    pub(super) changes: watch::Receiver<u64>,
}

/// Everything the background task and the callbacks share.
pub(super) struct Inner {
    pub(super) worker: Arc<dyn Worker>,
    pub(super) worker_id: String,
    pub(super) uri: Uri,
    pub(super) headers: HeaderMap,
    pub(super) dial_timeout: Duration,
    pub(super) max_ws_message_bytes: usize,
    pub(super) heartbeat_interval: Option<Duration>,
    pub(super) snapshot_debounce: Duration,
    pub(super) observer: Arc<dyn Observer>,
    pub(super) record_screens: bool,
    pub(super) backoff: Vec<Duration>,
    /// Time between pings, and how long their answer may take.
    pub(super) keepalive: (Duration, Duration),
    input_mode: InputMode,
    capabilities: Object,
    encoding: TermEncoding,
    max_event_data_chars: usize,
    frames: mpsc::Sender<Outbound>,
    changes: watch::Sender<u64>,
    pub(super) queues: tokio::sync::Mutex<Queues>,
    attached: Mutex<Option<Weak<dyn Session>>>,
    latest_snapshot: Mutex<Option<Object>>,
    resume_token: Mutex<Option<String>>,
    handlers: Mutex<HashMap<String, MessageHandler>>,
    logger: Logger,
}

struct Running {
    /// Set to stop; dropping it stops as well.
    stop: watch::Sender<Stop>,
    task: JoinHandle<()>,
}

/// The worker-side WebSocket bridge to the hub.
///
/// It connects to `<manager_url>/ws/worker/<worker_id>/term`, forwards the
/// session's output, answers snapshot requests, applies input and hijack
/// control, and reconnects with a growing delay until stopped. A worker is
/// never left paused by a lost connection. Dropping the bridge stops it.
pub struct TermBridge {
    pub(super) inner: Arc<Inner>,
    running: tokio::sync::Mutex<Option<Running>>,
}

impl fmt::Debug for TermBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TermBridge")
            .field("worker_id", &self.inner.worker_id)
            .finish_non_exhaustive()
    }
}

impl TermBridge {
    /// Validates `config` and builds a stopped bridge.
    ///
    /// # Errors
    ///
    /// [`BridgeError::InvalidConfig`] naming the setting that is wrong.
    pub fn new(config: BridgeConfig) -> Result<Self, BridgeError> {
        Self::with_backoff(config, RECONNECT_BACKOFF.to_vec())
    }

    /// One that waits as `backoff` says between two attempts, and from then on
    /// as its last entry does.
    pub(crate) fn with_backoff(
        config: BridgeConfig,
        backoff: Vec<Duration>,
    ) -> Result<Self, BridgeError> {
        let worker_id = config.worker_id;
        if !is_worker_id(&worker_id) {
            return Err(invalid(
                "worker_id",
                format!(
                    "must be 1 to {MAX_WORKER_ID_BYTES} bytes of letters, digits, '.', '_' or '-'"
                ),
            ));
        }
        let uri = parse_manager_url(&config.manager_url, &worker_id)?;
        for (name, value, range) in [
            (
                "max_ws_message_bytes",
                config.max_ws_message_bytes,
                MIN_WS_MESSAGE_BYTES..=MAX_WS_MESSAGE_BYTES,
            ),
            (
                "max_event_data_chars",
                config.max_event_data_chars,
                MIN_EVENT_DATA_CHARS..=MAX_EVENT_DATA_CHARS,
            ),
        ] {
            if !range.contains(&value) {
                let reason = format!("must be between {} and {}", range.start(), range.end());
                return Err(invalid(name, reason));
            }
        }
        for (name, value) in [
            ("dial_timeout", Some(config.dial_timeout)),
            ("heartbeat_interval", config.heartbeat_interval),
        ] {
            if value.is_some_and(|d| !timeout_in_range(d)) {
                return Err(invalid(name, "must be positive and at most an hour"));
            }
        }
        if config.record_screens && config.observer.is_none() {
            return Err(invalid("record_screens", "needs an observer"));
        }
        let mut headers = HeaderMap::new();
        if let Some(token) = config.bearer_token {
            let mut value = HeaderValue::try_from(format!("Bearer {token}"))
                .map_err(|_| invalid("bearer_token", "cannot be sent in a header"))?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
        if config
            .resume_token
            .as_deref()
            .is_some_and(|t| !is_usable_token(t))
        {
            return Err(invalid("resume_token", "empty or too long"));
        }
        let (frames, frames_rx) = mpsc::channel(SEND_QUEUE_FRAMES);
        let (changes, changes_rx) = watch::channel(0);
        Ok(Self {
            inner: Arc::new(Inner {
                worker: config.worker,
                worker_id,
                uri,
                headers,
                dial_timeout: config.dial_timeout,
                max_ws_message_bytes: config.max_ws_message_bytes,
                heartbeat_interval: config.heartbeat_interval,
                snapshot_debounce: config.snapshot_debounce,
                observer: config.observer.unwrap_or_else(|| Arc::new(Unobserved)),
                record_screens: config.record_screens,
                backoff,
                keepalive: (
                    Duration::from_secs(defaults::WS_PING_INTERVAL),
                    Duration::from_secs(defaults::WS_PING_TIMEOUT),
                ),
                input_mode: config.input_mode,
                capabilities: config.capabilities,
                encoding: config.encoding,
                max_event_data_chars: config.max_event_data_chars,
                frames,
                changes,
                queues: tokio::sync::Mutex::new(Queues {
                    frames: frames_rx,
                    changes: changes_rx,
                }),
                attached: Mutex::new(None),
                latest_snapshot: Mutex::new(None),
                resume_token: Mutex::new(config.resume_token),
                handlers: Mutex::new(HashMap::new()),
                logger: get_logger(Some(LOGGER)),
            }),
            running: tokio::sync::Mutex::new(None),
        })
    }

    /// Registers a handler for a control-message type the bridge itself does
    /// not handle, replacing an earlier one. An error it returns is logged.
    pub fn register_message_handler(
        &self,
        message_type: impl Into<String>,
        handler: MessageHandler,
    ) {
        lock(&self.inner.handlers).insert(message_type.into(), handler);
    }

    /// The resume token held, from the configuration or the hub. A secret.
    #[must_use]
    pub fn resume_token(&self) -> Option<String> {
        self.inner.resume_token()
    }

    /// Starts forwarding the worker's current session. A connection does this
    /// itself; call it when the worker opens a session later.
    pub fn attach_session(&self) {
        self.inner.attach_session();
    }

    /// Connects in the background. Does nothing while already running.
    ///
    /// # Errors
    ///
    /// [`BridgeError::NoRuntime`] outside a Tokio runtime.
    pub async fn start(&self) -> Result<(), BridgeError> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| BridgeError::NoRuntime)?;
        let mut running = self.running.lock().await;
        if running.as_ref().is_none_or(|r| r.task.is_finished()) {
            let (stop, stopping) = watch::channel(Stop::No);
            *running = Some(Running {
                stop,
                task: runtime.spawn(super::link::run(self.inner.clone(), stopping)),
            });
        }
        Ok(())
    }

    /// Disconnects and waits until the worker has been resumed.
    pub async fn stop(&self) {
        let running = self.running.lock().await.take();
        if let Some(Running { stop, task }) = running {
            stop.send_replace(Stop::Now);
            self.joined(task.await);
        }
    }

    /// As [`TermBridge::stop`], but sends what is still queued and the screen
    /// as it is first, for at most `within`.
    pub async fn finish(&self, within: Duration) {
        let running = self.running.lock().await.take();
        if let Some(Running { stop, mut task }) = running {
            let sent = async {
                self.inner.send_snapshot(None).await;
                stop.send_replace(Stop::Finish);
                (&mut task).await
            };
            let ended = if let Ok(ended) = timeout(within, sent).await {
                ended
            } else {
                stop.send_replace(Stop::Now);
                task.await
            };
            self.joined(ended);
        }
    }

    fn joined(&self, ended: Result<(), JoinError>) {
        if let Err(error) = ended {
            self.inner.warn(
                "term_bridge_task_failed",
                [("error", error.to_string().into())],
            );
        }
    }

    /// Whether the background task runs. It ends by itself when the hub
    /// refuses the worker for good (401, 403 or 404), or says that a later
    /// one took its place.
    pub async fn is_running(&self) -> bool {
        let running = self.running.lock().await;
        running.as_ref().is_some_and(|r| !r.task.is_finished())
    }
}

/// Whether `id` may be a worker's: what may name a session, and `.`.
fn is_worker_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.len() <= MAX_WORKER_ID_BYTES
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_usable_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_RESUME_TOKEN_BYTES
}

fn parse_manager_url(manager_url: &str, worker_id: &str) -> Result<Uri, BridgeError> {
    if manager_url.contains('?') {
        // The path would become part of the query.
        return Err(invalid("manager_url", "must not have a query"));
    }
    let id = utf8_percent_encode(worker_id, CONTROLS);
    let url = to_ws_url(manager_url, &format!("/ws/worker/{id}/term"));
    wsconn::parse_ws_url(&url).map_err(|error| {
        let reason = match error {
            WsConnectError::InvalidUrl("scheme must be ws or wss") => {
                "scheme must be http, https, ws or wss".to_owned()
            }
            other => other.to_string(),
        };
        invalid("manager_url", reason)
    })
}

impl Inner {
    fn fields<const N: usize>(&self, extra: [(&str, Value); N]) -> BTreeMap<String, Value> {
        frame(extra)
            .into_iter()
            .chain([("worker_id".to_owned(), self.worker_id.as_str().into())])
            .collect()
    }

    pub(super) fn debug<const N: usize>(&self, message: &str, extra: [(&str, Value); N]) {
        self.logger.debug_fields(message, &self.fields(extra));
    }

    pub(super) fn info<const N: usize>(&self, message: &str, extra: [(&str, Value); N]) {
        self.logger.info_fields(message, &self.fields(extra));
    }

    pub(super) fn warn<const N: usize>(&self, message: &str, extra: [(&str, Value); N]) {
        self.logger.warn_fields(message, &self.fields(extra));
    }

    pub(super) fn error<const N: usize>(&self, message: &str, extra: [(&str, Value); N]) {
        self.logger.error_fields(message, &self.fields(extra));
    }

    /// Logs a failure of the worker's own code, which never ends the
    /// connection.
    fn tolerate(&self, action: &str, result: Result<(), BoxError>) {
        if let Err(error) = result {
            self.debug(action, [("error", error.to_string().into())]);
        }
    }

    fn resume_token(&self) -> Option<String> {
        lock(&self.resume_token).clone()
    }

    /// The frames that open every connection. They are sent before the queue,
    /// which after an outage can be full of older output.
    pub(super) fn greeting(&self) -> Vec<Outbound> {
        let hello = self.hello(self.input_mode.as_str());
        let resume = self
            .resume_token()
            .map(|token| frame([("type", "resume".into()), ("token", token.into())]));
        [Some(hello), resume]
            .into_iter()
            .flatten()
            .map(Outbound::Control)
            .collect()
    }

    /// The frame that announces this worker and who may type.
    fn hello(&self, input_mode: &str) -> Object {
        let mut hello = frame([
            ("type", "worker_hello".into()),
            ("input_mode", input_mode.into()),
            ("ts", now_ts().into()),
            (
                "protocol",
                json!({
                    "min": MIN_PROTOCOL_VERSION,
                    "max": MAX_PROTOCOL_VERSION,
                    "preferred": PREFERRED_PROTOCOL_VERSION,
                }),
            ),
        ]);
        if !self.capabilities.is_empty() {
            hello.insert("capabilities".to_owned(), self.capabilities.clone().into());
        }
        hello
    }

    /// Queues a frame, unless the queue is full.
    pub(super) fn offer(&self, message: Outbound) -> bool {
        self.frames.try_send(message).is_ok()
    }

    pub(super) fn attach_session(self: &Arc<Self>) {
        let Some(session) = self.worker.session() else {
            return;
        };
        {
            let mut attached = lock(&self.attached);
            // A weak reference keeps the address from being reused.
            if attached
                .as_ref()
                .is_some_and(|known| std::ptr::addr_eq(known.as_ptr(), Arc::as_ptr(&session)))
            {
                return;
            }
            *attached = Some(Arc::downgrade(&session));
        }
        let bridge = Arc::downgrade(self);
        session.add_watch(Arc::new(move |state, raw| {
            if let Some(bridge) = bridge.upgrade() {
                bridge.screen_updated(state, raw);
            }
        }));
    }

    /// Forwards one screen update: the output now, and a snapshot once the
    /// screen has settled, so that viewers learn of the change unasked.
    fn screen_updated(&self, state: &Object, raw: &[u8]) {
        if raw.is_empty() {
            if state.get("resized") == Some(&Value::Bool(true)) {
                // Not a screen, only a note that the size changed. The hub
                // learns sizes from snapshots.
                self.changes.send_modify(|n| *n = n.wrapping_add(1));
            } else if let Some(text) = state.get("text").and_then(Value::as_str) {
                self.print(text);
            } else if let Some(mode) = state.get("input_mode").and_then(Value::as_str) {
                self.offer(Outbound::Control(self.hello(mode)));
            } else {
                *lock(&self.latest_snapshot) = Some(state.clone());
            }
            return;
        }
        *lock(&self.latest_snapshot) = Some(state.clone());
        self.print(&self.encoding.decode(raw));
    }

    /// Queues output, and has a snapshot follow it once the screen has settled.
    fn print(&self, text: &str) {
        // The hub caps the characters of one event; split what is longer.
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest.char_indices().nth(self.max_event_data_chars);
            let (piece, tail) = end.map_or((rest, ""), |(at, _)| {
                rest.split_at_checked(at).unwrap_or((rest, ""))
            });
            if !self.offer(Outbound::Term(piece.to_owned())) {
                self.debug("term_bridge_drop", [("reason", "queue_full".into())]);
                break;
            }
            rest = tail;
        }
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// The snapshot frame a viewer would be sent, or `None` without a session.
    pub(super) fn snapshot(self: &Arc<Self>) -> Option<Object> {
        let session = self.worker.session()?;
        self.attach_session();
        let state = session
            .snapshot()
            .or_else(|| lock(&self.latest_snapshot).clone())
            .unwrap_or_default();
        Some(snapshot_frame(&state, now_ts()))
    }

    /// Queues a snapshot behind the output that preceded it, waiting for room.
    pub(super) async fn send_snapshot(self: &Arc<Self>, request: Option<&str>) {
        if let Some(mut snapshot) = self.snapshot() {
            if let Some(id) = request {
                snapshot.insert("req_id".to_owned(), id.into());
            }
            // The receiver lives as long as `self`.
            let _ = self.frames.send(Outbound::Control(snapshot)).await;
        }
    }

    pub(super) async fn send_keys(&self, data: &str) {
        if let Some(session) = self.worker.session() {
            self.tolerate("send_keys_failed", session.send(data).await);
        }
    }

    /// Pauses or resumes the worker and reports it, even if the worker fails.
    pub(super) async fn set_hijacked(&self, enabled: bool) {
        let result = self.worker.set_hijacked(enabled).await;
        self.tolerate("set_hijacked_failed", result);
        self.offer(Outbound::Control(frame([
            ("type", "status".into()),
            ("hijacked", enabled.into()),
            ("ts", now_ts().into()),
        ])));
    }

    async fn set_size(&self, message: &Object) {
        // The defaults apply to a missing or non-positive size.
        let size = |key, default| {
            let n = safe_int(message.get(key), default, Some(1));
            u16::try_from(n).unwrap_or(u16::MAX)
        };
        if let Some(session) = self.worker.session() {
            let result = session.set_size(size("cols", 80), size("rows", 25)).await;
            self.tolerate("set_size_failed", result);
        }
    }

    /// Acts on one control message from the hub. An unknown one goes to the
    /// handler registered for it, or is ignored.
    pub(super) async fn dispatch(self: &Arc<Self>, message: Object) {
        let text = |key| message.get(key).and_then(Value::as_str).unwrap_or_default();
        let message_type = text("type");
        match message_type {
            "snapshot_req" => {
                self.send_snapshot(message.get("req_id").and_then(Value::as_str))
                    .await;
            }
            "control" => match text("action") {
                "pause" => self.set_hijacked(true).await,
                "resume" => self.set_hijacked(false).await,
                "step" => {
                    let result = self.worker.request_step().await;
                    self.tolerate("request_step_failed", result);
                }
                _ => {}
            },
            "resize" => self.set_size(&message).await,
            "session_token" => {
                let token = text("token");
                if is_usable_token(token) {
                    *lock(&self.resume_token) = Some(token.to_owned());
                    self.debug("term_bridge_resume_token", []);
                }
            }
            "resume_ok" | "resume_failed" => {
                let result = message_type.into();
                self.debug("term_bridge_resume_result", [("type", result)]);
            }
            _ => {
                let handler = lock(&self.handlers).get(message_type).cloned();
                let Some(handler) = handler else {
                    return;
                };
                let message_type = Value::from(message_type);
                if let Err(error) = handler(message).await {
                    let error = error.to_string().into();
                    self.warn(
                        "term_bridge_custom_handler_error",
                        [("mtype", message_type), ("error", error)],
                    );
                }
            }
        }
    }
}
