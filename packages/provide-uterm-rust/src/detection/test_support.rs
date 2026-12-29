// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared test fixtures.

use std::sync::Arc;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::*;

pub(super) fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

pub(super) fn pats(value: &Value) -> Vec<Pattern> {
    let items = value.as_array().expect("array");
    items.iter().cloned().map(obj).collect()
}

/// Mirrors the Python conftest `snap_factory`.
pub(super) fn snap_for(screen: &str, cursor_at_end: bool, cursor_y: usize) -> Snapshot {
    obj(json!({
        "screen": screen,
        "screen_hash": hex::encode(Sha256::digest(screen.as_bytes())),
        "cursor_at_end": cursor_at_end,
        "has_trailing_space": false,
        "cursor": {"y": cursor_y, "x": 0},
        "captured_at": 1000.0,
    }))
}

pub(super) fn snap(screen: &str) -> Snapshot {
    snap_for(screen, true, screen.matches('\n').count())
}

pub(super) fn clock(now: f64) -> Clock {
    Arc::new(move || now)
}
