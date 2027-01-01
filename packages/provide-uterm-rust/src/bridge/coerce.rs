// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading decoded JSON the way the Python reference does.

use serde_json::{json, Map, Value};

use crate::pycompat::parse_int;

/// `CPython`'s `int()` with a fallback: booleans count as 0 and 1, floats
/// truncate, and strings may carry whitespace, a sign, digit separators and
/// any Unicode decimal digits. A missing, unusable or too small value gives
/// `default`. Values past `i64` saturate.
pub(crate) fn safe_int(value: Option<&Value>, default: i64, min: Option<i64>) -> i64 {
    let parsed = match value {
        Some(Value::Bool(flag)) => Some(i64::from(*flag)),
        Some(Value::Number(number)) => number.as_i64().or_else(|| truncate(number.as_f64()?)),
        Some(Value::String(text)) => parse_int(text),
        _ => None,
    };
    parsed
        .filter(|&n| min.is_none_or(|min| n >= min))
        .unwrap_or(default)
}

#[allow(clippy::cast_possible_truncation)] // truncation is `int(float)`; the cast saturates.
fn truncate(number: f64) -> Option<i64> {
    number.is_finite().then_some(number as i64)
}

/// Python's `bool()` of a decoded value.
pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// The `snapshot` frame for a session's screen state, with the reference's
/// defaults for whatever the state lacks.
pub(super) fn snapshot_frame(state: &Map<String, Value>, ts: f64) -> Map<String, Value> {
    let text = |key| state.get(key).and_then(Value::as_str).unwrap_or_default();
    let flag = |key, default| state.get(key).map_or(default, truthy);
    let size = |key, default| match safe_int(state.get(key), default, None) {
        0 => default,
        n => n,
    };
    let present = |key| state.get(key).filter(|v| !v.is_null()).cloned();
    let entries = [
        ("type", "snapshot".into()),
        ("screen", text("screen").into()),
        (
            "cursor",
            present("cursor").unwrap_or_else(|| json!({ "x": 0, "y": 0 })),
        ),
        ("cols", size("cols", 80).into()),
        ("rows", size("rows", 25).into()),
        ("screen_hash", text("screen_hash").into()),
        ("cursor_at_end", flag("cursor_at_end", true).into()),
        (
            "has_trailing_space",
            flag("has_trailing_space", false).into(),
        ),
        (
            "prompt_detected",
            present("prompt_detected").unwrap_or_default(),
        ),
        ("ts", ts.into()),
    ];
    entries
        .map(|(key, value)| (key.to_owned(), value))
        .into_iter()
        .chain(
            state
                .get("ansi_repaint")
                .filter(|v| v.is_string())
                .map(|v| ("ansi_repaint".to_owned(), v.clone())),
        )
        .collect()
}
