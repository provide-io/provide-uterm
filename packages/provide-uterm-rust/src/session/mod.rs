// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Terminal-session interfaces shared by transports, emulation and I/O helpers,
//! plus ports of `provide.uterm.io` ([`PromptWaiter`], [`InputSender`]) and
//! `provide.uterm.expect` ([`send_and_expect`]). Go package `session`.
//!
//! Cancellation is by dropping the future.

mod expect;
mod io;

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

pub use expect::{send_and_expect, ExpectOptions, ExpectResult, DEFAULT_EXPECT_TIMEOUT};
pub use io::{
    AcceptFn, InputSender, InputType, PromptCandidate, PromptResult, PromptWaiter, RejectReason,
    RejectedFn, ScreenFn, SeenFn, WaitOptions, DEFAULT_PROMPT_IDLE_GRACE_RATIO,
    DEFAULT_PROMPT_READ_INTERVAL, DEFAULT_PROMPT_TIMEOUT, DEFAULT_WAIT_AFTER,
};

#[cfg(test)]
mod tests;

/// Longest wait any helper accepts.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Largest payload a helper will send in one call.
pub const MAX_SEND_BYTES: usize = 1 << 20;

/// The error type a session implementation may return.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// A session-helper failure.
#[derive(Debug, Error)]
pub enum SessionError {
    /// The session reports it is not connected.
    #[error("session disconnected")]
    Disconnected,
    /// No matching prompt appeared in time.
    #[error("no prompt detected within {}ms", .0.as_millis())]
    Timeout(Duration),
    /// An argument is out of range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(&'static str),
    /// The expected-output pattern does not compile.
    #[error(transparent)]
    Pattern(#[from] crate::redaction::RedactionError),
    /// The session itself failed.
    #[error("session error: {0}")]
    Session(#[source] BoxError),
}

/// A screen cursor position.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// Column.
    pub x: i64,
    /// Row.
    pub y: i64,
}

/// The prompt detector's result, attached to a snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptDetection {
    /// Rule identifier.
    pub prompt_id: String,
    /// `single_key`, `multi_key`, `any_key`, or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input_type: String,
    /// Whether the screen had stopped changing. Left out when it had not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_idle: bool,
    /// Values extracted from the screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kv_data: Option<Map<String, Value>>,
}

/// The emulated screen state (`TerminalEmulator.get_snapshot()`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    /// Screen text.
    pub screen: String,
    /// Digest of the screen.
    pub screen_hash: String,
    /// Cursor position.
    pub cursor: Cursor,
    /// Width.
    pub cols: u32,
    /// Height.
    pub rows: u32,
    /// Terminal type.
    pub term: String,
    /// Cursor follows the last character.
    pub cursor_at_end: bool,
    /// The cursor line ends in a space.
    pub has_trailing_space: bool,
    /// Tail of the raw stream.
    pub raw_tail: String,
    /// Capture time, seconds since the epoch.
    pub captured_at: f64,
    /// Detected prompt, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_detected: Option<PromptDetection>,
}

/// What [`PromptWaiter`] and [`InputSender`] need of a session.
#[async_trait]
pub trait Session: Send + Sync {
    /// Wait until new bytes arrive or `timeout` elapses; reports whether new
    /// data arrived.
    async fn wait_for_update(&self, timeout: Duration) -> Result<bool, BoxError>;
    /// The latest screen state, without network I/O.
    fn snapshot(&self) -> Snapshot;
    /// Write `data` to the session.
    async fn send(&self, data: &str) -> Result<(), BoxError>;
    /// Whether the session is connected.
    fn is_connected(&self) -> bool {
        true
    }
    /// How long until the screen will count as idle, if the session can tell.
    fn seconds_until_idle(&self) -> Option<f64> {
        None
    }
}

/// What [`send_and_expect`] needs of a session.
#[async_trait]
pub trait ExpectSession: Send + Sync {
    /// Write `data` to the session.
    async fn send(&self, data: &str) -> Result<(), BoxError>;
    /// The latest screen state.
    fn snapshot(&self) -> Snapshot;
    /// A counter that advances on every screen change.
    fn screen_change_seq(&self) -> u64;
    /// Wait until the screen changes past `since`; reports whether it did.
    async fn wait_for_screen_change(&self, timeout: Duration, since: u64)
        -> Result<bool, BoxError>;
}
