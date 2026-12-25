// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a tunnel agent's binary message means to the server.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::frames::{make_snapshot_frame, Frame as _, SnapshotParams};
use crate::pycompat::{loads, strip, truthy};
use crate::tunnelclient::{decode_control, decode_frame, CHANNEL_HTTP};

/// The types an agent may put on the HTTP channel start with this. Its
/// messages reach browsers as control frames, so a free choice of type would
/// let it forge the server's own, such as `hijack_state`.
const HTTP_TYPE_PREFIX: &str = "http";

/// A message of a tunnel agent, read. Nothing in it is trusted yet.
#[derive(Debug, Clone, PartialEq)]
pub enum TunnelMessage {
    /// The agent opened a terminal. `hijack` is what it says of who may type:
    /// `Some(true)` for the holder of the lease only, `None` for a mode there
    /// is not.
    Open {
        /// Whether typing needs the lease.
        hijack: Option<bool>,
    },
    /// The agent's screen: a `snapshot` frame's payload.
    Snapshot(Map<String, Value>),
    /// An HTTP inspection message, tagged with its channel.
    Http(Map<String, Value>),
    /// Terminal output, which may end inside a character.
    Output(Vec<u8>),
    /// The end of a channel.
    End(u8),
    /// A control message the server only takes note of, by type.
    Note(&'static str),
    /// A message that says nothing, or not in a way that can be read.
    Unusable(&'static str),
}

impl TunnelMessage {
    /// Reads a message; `now` stamps a screen that carries no time.
    #[must_use]
    pub fn parse(data: &[u8], now: f64) -> Self {
        let Ok(frame) = decode_frame(data) else {
            return Self::Unusable("tunnel_short_frame");
        };
        if frame.is_control() {
            return match decode_control(&frame.payload) {
                Ok(message) => control(&message, now),
                Err(_) => Self::Unusable("tunnel_bad_control"),
            };
        }
        if frame.is_eof() {
            return Self::End(frame.channel);
        }
        if frame.channel == CHANNEL_HTTP {
            return http(&frame.payload);
        }
        if frame.payload.is_empty() {
            return Self::Unusable("tunnel_empty_frame");
        }
        Self::Output(frame.payload.clone())
    }
}

fn control(message: &Map<String, Value>, now: f64) -> TunnelMessage {
    match message.get("type").and_then(Value::as_str) {
        Some("open") => TunnelMessage::Open {
            hijack: match message.get("input_mode").map(Value::as_str) {
                None | Some(Some("open")) => Some(false),
                Some(Some("hijack")) => Some(true),
                Some(_) => None,
            },
        },
        Some("snapshot") => snapshot(message, now).map_or(
            TunnelMessage::Unusable("tunnel_bad_snapshot"),
            TunnelMessage::Snapshot,
        ),
        Some("resize") => TunnelMessage::Note("tunnel_resize"),
        Some("close") => TunnelMessage::Note("tunnel_close"),
        _ => TunnelMessage::Note("tunnel_unknown_control"),
    }
}

fn http(payload: &[u8]) -> TunnelMessage {
    let text = std::str::from_utf8(payload).ok();
    let Some(Value::Object(mut message)) = text.and_then(|text| loads(text).ok()) else {
        return TunnelMessage::Unusable("tunnel_bad_http_frame");
    };
    let allowed = message.get("type").is_none_or(|kind| {
        kind.as_str()
            .is_some_and(|kind| kind.starts_with(HTTP_TYPE_PREFIX))
    });
    if !allowed {
        return TunnelMessage::Unusable("tunnel_bad_http_type");
    }
    message.insert("_channel".to_owned(), "http".into());
    TunnelMessage::Http(message)
}

/// `str(message.get(key, ""))`, for a field that is text or nothing.
fn text(message: &Map<String, Value>, key: &str) -> Option<String> {
    match message.get(key) {
        None => Some(String::new()),
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => None,
    }
}

/// An integer, or text that spells one; anything else is `None`.
pub(super) fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number.as_i64().or_else(|| truncated(number.as_f64()?)),
        Value::String(text) => strip(text).parse().ok(),
        _ => None,
    }
}

// Reason: truncation is what `int(float)` does, and the cast saturates.
#[allow(clippy::cast_possible_truncation)]
fn truncated(number: f64) -> Option<i64> {
    number.is_finite().then_some(number as i64)
}

fn snapshot(message: &Map<String, Value>, now: f64) -> Option<Map<String, Value>> {
    let size = |key: &str, default: i64| {
        let given = message.get(key).and_then(integer);
        given.filter(|size| *size >= 1).unwrap_or(default)
    };
    let cursor = match message.get("cursor") {
        None => BTreeMap::from([("x".to_owned(), 0), ("y".to_owned(), 0)]),
        Some(Value::Object(cursor)) => cursor
            .iter()
            .map(|(axis, at)| Some((axis.clone(), at.as_i64()?)))
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
    let prompt_detected = match message.get("prompt_detected") {
        None | Some(Value::Null) => None,
        Some(Value::Object(prompt)) => Some(prompt.clone()),
        Some(_) => return None,
    };
    let raw_tail = match message.get("raw_tail") {
        None | Some(Value::Null) => None,
        Some(Value::String(tail)) => Some(tail.clone()),
        Some(_) => return None,
    };
    let sent_at = message.get("ts").and_then(Value::as_f64);
    let mut frame = make_snapshot_frame(SnapshotParams {
        screen: text(message, "screen")?,
        cursor,
        cols: size("cols", 80),
        rows: size("rows", 25),
        screen_hash: text(message, "screen_hash")?,
        cursor_at_end: message.get("cursor_at_end").is_none_or(truthy),
        has_trailing_space: message.get("has_trailing_space").is_some_and(truthy),
        prompt_detected,
        ts: Some(sent_at.filter(|at| at.is_finite()).unwrap_or(now)),
        raw_tail,
    });
    frame.chunks_read = message.get("chunks_read").and_then(Value::as_i64);
    frame.bytes_read = message.get("bytes_read").and_then(Value::as_i64);
    frame.to_payload().ok()
}
