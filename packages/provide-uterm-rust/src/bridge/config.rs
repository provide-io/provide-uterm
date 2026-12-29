// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a bridge is built from: the worker it serves and its settings.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use thiserror::Error;

use super::{BoxError, Observer};
use crate::controlchannel::ws_bytes_to_channel_str;
use crate::defaults;
use crate::screen::decode_cp437;

const DEFAULT_DIAL_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_WS_MESSAGE_BYTES: usize = 1024 * 1024;

type Object = Map<String, Value>;

/// Called by a [`Session`] on each screen update, with the screen state and
/// the raw output that led to it. It never blocks.
///
/// Empty output with `"resized": true` in the state reports a size change, and
/// with an `"input_mode"` that the session's own program chose who may type.
pub type Watch = Arc<dyn Fn(&Object, &[u8]) + Send + Sync>;

/// Handles an application's own control messages.
pub type MessageHandler =
    Arc<dyn Fn(Object) -> BoxFuture<'static, Result<(), BoxError>> + Send + Sync>;

/// The terminal session a bridge forwards.
pub trait Session: Send + Sync {
    /// Registers a callback for every screen update.
    fn add_watch(&self, watch: Watch);

    /// Delivers keystrokes to the terminal.
    fn send<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Resizes the terminal. The size comes from the hub: bound it to what
    /// the terminal can hold.
    fn set_size(&self, cols: u16, rows: u16) -> BoxFuture<'_, Result<(), BoxError>>;

    /// The emulator's current state, or `None` when unavailable.
    fn snapshot(&self) -> Option<Object>;
}

/// The worker a bridge serves.
pub trait Worker: Send + Sync {
    /// The active session, or `None` when disconnected.
    fn session(&self) -> Option<Arc<dyn Session>>;

    /// Pauses or resumes the automation.
    fn set_hijacked(&self, enabled: bool) -> BoxFuture<'_, Result<(), BoxError>>;

    /// Lets the paused automation run one iteration.
    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>>;
}

/// Who may type into a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    /// Any connected browser with the role to.
    #[default]
    Open,
    /// Only the holder of a hijack lease.
    Hijack,
}

impl InputMode {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Hijack => "hijack",
        }
    }
}

/// How raw terminal bytes become text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TermEncoding {
    /// Code page 437, as the reference decodes them.
    #[default]
    Cp437,
    /// One character per byte.
    Latin1,
}

impl TermEncoding {
    pub(super) fn decode(self, raw: &[u8]) -> String {
        match self {
            Self::Cp437 => decode_cp437(raw),
            Self::Latin1 => ws_bytes_to_channel_str(raw),
        }
    }
}

/// Configures a [`TermBridge`](super::TermBridge), whose constructor checks
/// it.
#[derive(Clone)]
pub struct BridgeConfig {
    /// The worker to serve.
    pub worker: Arc<dyn Worker>,
    /// The worker's id, one URL path segment.
    pub worker_id: String,
    /// Base URL of the hub (`http`, `https`, `ws` or `wss`).
    pub manager_url: String,
    /// Input mode advertised in the hello.
    pub input_mode: InputMode,
    /// Largest inbound message (1 KiB to 10 MiB, default 1 MiB).
    pub max_ws_message_bytes: usize,
    /// Most characters in one terminal event (256 to 1 Mi, default 8192). Not
    /// above the hub's own cap, or it drops the excess.
    pub max_event_data_chars: usize,
    /// Capabilities advertised in the hello, when not empty.
    pub capabilities: Object,
    /// How often to send an inline heartbeat frame, if at all.
    pub heartbeat_interval: Option<Duration>,
    /// How long the screen must have been changing before a snapshot is
    /// pushed (default 0.1 seconds).
    pub snapshot_debounce: Duration,
    /// Token of an earlier connection to resume.
    pub resume_token: Option<String>,
    /// Encoding of the terminal's output.
    pub encoding: TermEncoding,
    /// Bound on one connection attempt (default 30 seconds).
    pub dial_timeout: Duration,
    /// Worker token, sent as `Authorization: Bearer <token>`.
    pub bearer_token: Option<String>,
    /// Sees each connection's traffic.
    pub observer: Option<Arc<dyn Observer>>,
    /// Offers the observer the screen as it settles.
    pub record_screens: bool,
}

impl BridgeConfig {
    /// The defaults for a worker.
    pub fn new(
        worker: Arc<dyn Worker>,
        worker_id: impl Into<String>,
        manager_url: impl Into<String>,
    ) -> Self {
        Self {
            worker,
            worker_id: worker_id.into(),
            manager_url: manager_url.into(),
            input_mode: InputMode::default(),
            max_ws_message_bytes: DEFAULT_WS_MESSAGE_BYTES,
            max_event_data_chars: defaults::MAX_EVENT_DATA_CHARS,
            capabilities: Object::new(),
            heartbeat_interval: None,
            snapshot_debounce: Duration::from_secs_f64(defaults::SNAPSHOT_PUSH_DEBOUNCE_S),
            resume_token: None,
            encoding: TermEncoding::default(),
            dial_timeout: DEFAULT_DIAL_TIMEOUT,
            bearer_token: None,
            observer: None,
            record_screens: false,
        }
    }
}

/// Tokens are left out.
impl fmt::Debug for BridgeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeConfig")
            .field("worker_id", &self.worker_id)
            .field("input_mode", &self.input_mode)
            .field("encoding", &self.encoding)
            .finish_non_exhaustive()
    }
}

/// Why a bridge or watchdog could not be set up.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BridgeError {
    /// A setting is malformed or out of range.
    #[error("invalid {name}: {reason}")]
    InvalidConfig {
        /// The setting.
        name: &'static str,
        /// What is wrong with it. Never repeats a credential.
        reason: String,
    },
    /// Background work needs a running Tokio runtime.
    #[error("no Tokio runtime is running")]
    NoRuntime,
}

pub(super) fn invalid(name: &'static str, reason: impl Into<String>) -> BridgeError {
    BridgeError::InvalidConfig {
        name,
        reason: reason.into(),
    }
}
