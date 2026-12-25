// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Wire encoding of hub messages (Go `hub/frames_encode.go`).

use serde_json::{json, Value};

use super::eventbus::{py_str, Event};
use crate::controlchannel::{encode_control_frame, encode_terminal_data};
use crate::frames::{make_error_frame, Frame};

/// A message's `type`.
pub(super) fn kind(msg: &Event) -> &str {
    msg.get("type").and_then(Value::as_str).unwrap_or_default()
}

/// Encodes a message for browsers: a `term` message as terminal data, anything
/// else as a control frame.
#[must_use]
pub fn encode_browser_frame(msg: &Event) -> String {
    encode(msg, "term")
}

/// Encodes a message for a worker: an `input` message as terminal data,
/// anything else as a control frame.
#[must_use]
pub fn encode_worker_frame(msg: &Event) -> String {
    encode(msg, "input")
}

fn encode(msg: &Event, terminal: &str) -> String {
    if kind(msg) == terminal {
        encode_terminal_data(&py_str(msg.get("data")))
    } else {
        encode_control_frame(msg)
    }
}

/// A typed frame as a control frame. The hub's own frames always serialise.
pub(super) fn encode_typed(frame: &dyn Frame) -> String {
    encode_control_frame(&frame.to_payload().unwrap_or_default())
}

pub(super) fn encode_error(message: &str) -> String {
    encode_typed(&make_error_frame(message))
}

/// The object a `json!` literal makes.
pub(super) fn object(value: Value) -> Event {
    match value {
        Value::Object(map) => map,
        _ => Event::new(),
    }
}

/// The frame that lets a worker run on by itself.
pub(super) fn resume_frame(owner: &str, ts: f64) -> Event {
    object(json!({
        "type": "control", "action": "resume", "owner": owner, "lease_s": 0, "ts": ts,
    }))
}
