// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Builders for server-originated frames.
//!
//! Where the Python builders take `ts=None`, these take `ts: None`, and stamp
//! the current time.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::schema::{
    AnalysisFrame, ErrorFrame, HeartbeatAckFrame, HelloFrame, HijackStateFrame, IdentityFrame,
    PongFrame, SnapshotFrame, StatusFrame, TermFrame, WorkerConnectedFrame,
    WorkerDisconnectedFrame,
};
use super::Payload;

/// Current Unix time in seconds, as `time.time()`.
fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn stamp(ts: Option<f64>) -> f64 {
    ts.unwrap_or_else(now_ts)
}

/// Builds an `error` frame.
#[must_use]
pub fn make_error_frame(message: impl Into<String>) -> ErrorFrame {
    ErrorFrame {
        message: message.into(),
        ..ErrorFrame::default()
    }
}

/// Builds a `pong` frame.
#[must_use]
pub fn make_pong_frame(ts: Option<f64>) -> PongFrame {
    PongFrame {
        ts: Some(stamp(ts)),
        ..PongFrame::default()
    }
}

/// Builds a `heartbeat_ack` frame.
#[must_use]
pub fn make_heartbeat_ack_frame(lease_expires_at: f64, ts: Option<f64>) -> HeartbeatAckFrame {
    HeartbeatAckFrame {
        lease_expires_at,
        ts: Some(stamp(ts)),
        ..HeartbeatAckFrame::default()
    }
}

/// Builds a `worker_connected` frame.
#[must_use]
pub fn make_worker_connected_frame(
    worker_id: impl Into<String>,
    ts: Option<f64>,
) -> WorkerConnectedFrame {
    WorkerConnectedFrame {
        worker_id: worker_id.into(),
        ts: Some(stamp(ts)),
        ..WorkerConnectedFrame::default()
    }
}

/// Builds a `worker_disconnected` frame.
#[must_use]
pub fn make_worker_disconnected_frame(
    worker_id: impl Into<String>,
    ts: Option<f64>,
) -> WorkerDisconnectedFrame {
    WorkerDisconnectedFrame {
        worker_id: worker_id.into(),
        ts: Some(stamp(ts)),
        ..WorkerDisconnectedFrame::default()
    }
}

/// Builds a `term` frame.
#[must_use]
pub fn make_term_frame(data: impl Into<String>, ts: Option<f64>) -> TermFrame {
    TermFrame {
        data: data.into(),
        ts: Some(stamp(ts)),
        ..TermFrame::default()
    }
}

/// Arguments of [`make_snapshot_frame`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapshotParams {
    /// Screen text.
    pub screen: String,
    /// Cursor position, keyed `x` and `y`.
    pub cursor: BTreeMap<String, i64>,
    /// Screen width.
    pub cols: i64,
    /// Screen height.
    pub rows: i64,
    /// Hash of the screen text.
    pub screen_hash: String,
    /// Whether the cursor sits after the last visible character.
    pub cursor_at_end: bool,
    /// Whether the cursor line ends in a space.
    pub has_trailing_space: bool,
    /// Detected prompt, if any.
    pub prompt_detected: Option<Payload>,
    /// Timestamp; `None` stamps the current time.
    pub ts: Option<f64>,
    /// Rolling tail of raw output.
    pub raw_tail: Option<String>,
}

/// Builds a `snapshot` frame.
#[must_use]
pub fn make_snapshot_frame(params: SnapshotParams) -> SnapshotFrame {
    SnapshotFrame {
        screen: params.screen,
        cursor: Some(params.cursor),
        cols: Some(params.cols),
        rows: Some(params.rows),
        screen_hash: Some(params.screen_hash),
        cursor_at_end: Some(params.cursor_at_end),
        has_trailing_space: Some(params.has_trailing_space),
        prompt_detected: params.prompt_detected,
        raw_tail: params.raw_tail,
        ts: Some(stamp(params.ts)),
        ..SnapshotFrame::default()
    }
}

/// Builds an `analysis` frame.
#[must_use]
pub fn make_analysis_frame(
    formatted: impl Into<String>,
    raw: Option<Value>,
    ts: Option<f64>,
) -> AnalysisFrame {
    AnalysisFrame {
        formatted: formatted.into(),
        raw,
        ts: Some(stamp(ts)),
        ..AnalysisFrame::default()
    }
}

/// Builds a `hijack_state` frame.
#[must_use]
pub fn make_hijack_state_frame(
    hijacked: bool,
    owner: Option<String>,
    lease_expires_at: Option<f64>,
    input_mode: impl Into<String>,
) -> HijackStateFrame {
    HijackStateFrame {
        hijacked,
        owner,
        lease_expires_at,
        input_mode: Some(input_mode.into()),
        ..HijackStateFrame::default()
    }
}

/// Builds a `hello` frame advertising the server defaults from
/// `spec/behavior.json`: MCP and VNC support. For a bare frame use
/// [`HelloFrame::default`].
#[must_use]
pub fn make_hello_frame_with_defaults() -> HelloFrame {
    HelloFrame {
        mcp_supported: Some(true),
        vnc_supported: Some(true),
        ..HelloFrame::default()
    }
}

/// Builds an `identity` frame with the default version, fingerprint and
/// transport.
#[must_use]
pub fn new_identity_frame(subject: impl Into<String>) -> IdentityFrame {
    IdentityFrame {
        subject: subject.into(),
        ..IdentityFrame::default()
    }
}

/// Reads a worker's status payload, defaulting `type` to `"status"` and `ts`
/// to the current time when absent.
///
/// Every other key lands in `extra`, as does a `type` that is not a string or
/// a `ts` that is not a number.
#[must_use]
pub fn coerce_worker_status_frame(payload: Payload) -> StatusFrame {
    let mut frame = StatusFrame::default();
    if !payload.contains_key("ts") {
        frame.ts = Some(now_ts());
    }
    for (key, value) in payload {
        match (key.as_str(), &value) {
            ("type", Value::String(kind)) => frame.r#type.clone_from(kind),
            ("ts", Value::Number(ts)) => frame.ts = ts.as_f64(),
            _ => {
                frame.extra.insert(key, value);
            }
        }
    }
    frame
}
