// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The notifications `pam_uterm.so` sends: one JSON object per line. An open
//! event can start a root-side session, so anything not understood is dropped
//! — without ending the connection that sent it. Reference `pam_listener.py`.

use std::future::Future;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use super::config::{int, truthy};
use super::frame::{now_ts, py_bool};
use super::warn;
use crate::pycompat::{float_repr, loads, str_repr};

/// Longest line that is parsed, newline included. It has to hold the
/// `ssh_auth_info` key lines of an open event. (The Go port still has the
/// reference's earlier 4096, and so drops such an event.)
pub const NOTIFY_MAX_LINE: usize = 16384;
/// Longest run without a newline that is skipped before the connection is
/// dropped: the reference's stream limit.
pub const NOTIFY_MAX_DISCARD: usize = 65536;
/// How long one line may take to arrive.
pub const NOTIFY_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// What happened to the login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PamEventKind {
    /// `open`.
    Open,
    /// `close`.
    Close,
}

/// What the login asks of the server. Anything but exactly `capture` is
/// [`PamMode::Notify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PamMode {
    /// Only tell the server.
    #[default]
    Notify,
    /// The login's shell writes to a capture socket.
    Capture,
}

/// One notification. The username is the sender's word, not yet validated.
#[derive(Debug, Clone, PartialEq)]
pub struct PamEvent {
    /// Open or close.
    pub event: PamEventKind,
    /// Who logged in; never empty.
    pub username: String,
    /// The login's terminal, or empty.
    pub tty: String,
    /// The login process, or 0 when the sender did not say.
    pub pid: i64,
    /// Notify or capture.
    pub mode: PamMode,
    /// Where a captured shell will write.
    pub capture_socket: Option<String>,
    /// Public-key lines sshd exposed for the login.
    pub ssh_auth_info: Option<Vec<String>>,
    /// The process's start time in clock ticks, which tells it from a later
    /// process with the same pid.
    pub start_ticks: Option<i64>,
    /// When the event was parsed, in seconds since the epoch.
    pub timestamp: f64,
}

/// Parses one line, or `None` when it is not an event.
#[must_use]
pub fn parse_event(line: &[u8]) -> Option<PamEvent> {
    let text = String::from_utf8_lossy(line);
    let Ok(value) = loads(text.trim()) else {
        warn("pam_notify_listener bad_json");
        return None;
    };
    let Value::Object(data) = value else {
        warn("pam_notify_listener non_object_json");
        return None;
    };
    let event = match data.get("event").and_then(Value::as_str) {
        Some("open") => PamEventKind::Open,
        Some("close") => PamEventKind::Close,
        _ => {
            warn("pam_notify_listener unknown_event");
            return None;
        }
    };
    let Some(username) = text_field(&data, "username") else {
        warn("pam_notify_listener missing username — dropped");
        return None;
    };
    let mode = match text_field(&data, "mode").as_deref() {
        Some("capture") => PamMode::Capture,
        _ => PamMode::Notify,
    };
    let ssh_auth_info: Option<Vec<String>> = data
        .get("ssh_auth_info")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .filter(|key| !key.is_empty())
                .map(Into::into)
                .collect()
        });
    Some(PamEvent {
        event,
        username,
        tty: text_field(&data, "tty").unwrap_or_default(),
        pid: number_field(&data, "pid"),
        mode,
        capture_socket: text_field(&data, "capture_socket"),
        ssh_auth_info: ssh_auth_info.filter(|keys| !keys.is_empty()),
        start_ticks: Some(number_field(&data, "start_ticks")).filter(|&ticks| ticks != 0),
        timestamp: now_ts(),
    })
}

/// `str(data[key])` when the value is truthy.
fn text_field(data: &Map<String, Value>, key: &str) -> Option<String> {
    data.get(key).filter(|value| truthy(value)).map(py_str)
}

/// `int(data[key] or 0)`, or 0 for what is not a number.
fn number_field(data: &Map<String, Value>, key: &str) -> i64 {
    match data.get(key) {
        Some(Value::Bool(value)) => (*value).into(),
        Some(value) => int(value).unwrap_or(0),
        None => 0,
    }
}

/// Python's `str()` of a decoded JSON value. The parser bounds the nesting.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(value) => py_bool(*value).into(),
        Value::Number(number) => {
            let text = number.to_string();
            match number.as_f64() {
                Some(float) if text.contains(['.', 'e', 'E']) => float_repr(float),
                _ => text,
            }
        }
        Value::String(text) => str_repr(text),
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(py_repr).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(map) => {
            let items: Vec<_> = map
                .iter()
                .map(|(key, value)| format!("{}: {}", str_repr(key), py_repr(value)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

enum Line {
    Complete,
    Oversized,
    End,
}

/// Reads one line into `line`, never holding more than [`NOTIFY_MAX_LINE`]
/// bytes of it. The last line needs no newline.
async fn next_line<R: AsyncBufRead + Unpin>(reader: &mut R, line: &mut Vec<u8>) -> Line {
    line.clear();
    let mut total = 0;
    loop {
        let Ok(available) = reader.fill_buf().await else {
            return Line::End;
        };
        let newline = available.iter().position(|&b| b == b'\n');
        let taken = newline.map_or(available.len(), |at| at + 1);
        let ended = newline.is_some() || taken == 0;
        total += taken;
        if total <= NOTIFY_MAX_LINE {
            line.extend(available.iter().take(taken));
        }
        reader.consume(taken);
        if total > NOTIFY_MAX_DISCARD || (ended && total == 0) {
            return Line::End;
        }
        if ended {
            return if total > NOTIFY_MAX_LINE {
                Line::Oversized
            } else {
                Line::Complete
            };
        }
    }
}

/// Hands each event on a connection to `on_event`, in order, until the sender
/// closes, stalls for [`NOTIFY_READ_TIMEOUT`], or sends
/// [`NOTIFY_MAX_DISCARD`] bytes without a newline.
pub async fn read_events<R, F, Fut>(mut reader: R, mut on_event: F)
where
    R: AsyncBufRead + Unpin,
    F: FnMut(PamEvent) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut line = Vec::new();
    loop {
        match tokio::time::timeout(NOTIFY_READ_TIMEOUT, next_line(&mut reader, &mut line)).await {
            Ok(Line::Complete) => {
                if let Some(event) = parse_event(&line) {
                    on_event(event).await;
                }
            }
            Ok(Line::Oversized) => warn("pam_notify_listener oversized_line — dropped"),
            Ok(Line::End) => return,
            Err(_) => {
                warn("pam_notify_listener readline_timeout — dropping connection");
                return;
            }
        }
    }
}
