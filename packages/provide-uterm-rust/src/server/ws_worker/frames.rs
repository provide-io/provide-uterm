// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control frames from a worker, checked and rebuilt before anyone sees them.

use serde_json::{json, Map, Value};

use crate::bridge::coerce::safe_int;
use crate::hub::Event;
use crate::pycompat::{str_value, truthy};

/// A frame that is not what its type says. The text is for the log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {problem}")]
pub(super) struct InvalidFrame {
    field: &'static str,
    problem: &'static str,
}

fn invalid<T>(field: &'static str, problem: &'static str) -> Result<T, InvalidFrame> {
    Err(InvalidFrame { field, problem })
}

/// Whether every number in `value` is one JSON can carry back out. `1e999` is
/// read as infinity, written as `Infinity`, and no browser reads that.
pub(in crate::server) fn is_finite(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Array(items) => items.iter().all(is_finite),
        Value::Object(fields) => fields.values().all(is_finite),
        _ => true,
    }
}

/// `_safe_float`: a number, a flag or a text that reads as one; never anything
/// that is not finite.
fn safe_float(value: Option<&Value>, default: f64) -> f64 {
    let read = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    };
    read.filter(|number: &f64| number.is_finite())
        .unwrap_or(default)
}

/// An integer as pydantic reads one by default: whole floats, flags and texts
/// count, fractions do not.
#[allow(clippy::cast_possible_truncation)] // Checked to be whole; a huge one saturates.
fn lax_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number.as_i64().or_else(|| {
            let number = number.as_f64()?;
            (number.is_finite() && number.fract() == 0.0).then_some(number as i64)
        }),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// A worker's ingest counter. Anything but a number counts as absent: a worker
/// without counters must not look like one that has read nothing.
fn counter(value: Option<&Value>) -> Value {
    value
        .filter(|value| value.is_i64() || value.is_u64())
        .cloned()
        .unwrap_or_default()
}

fn text(message: &Map<String, Value>, key: &str) -> Value {
    message.get(key).map_or_else(String::new, str_value).into()
}

fn cursor(value: Option<&Value>) -> Result<Value, InvalidFrame> {
    let Some(value) = value else {
        return Ok(json!({"x": 0, "y": 0}));
    };
    let Value::Object(cursor) = value else {
        return invalid("cursor", "not an object");
    };
    let mut read = Map::new();
    for (axis, position) in cursor {
        let Some(position) = lax_int(position) else {
            return invalid("cursor", "not an integer");
        };
        read.insert(axis.clone(), position.into());
    }
    Ok(Value::Object(read))
}

/// The snapshot for the browsers, with absent parts as explicit nulls.
fn snapshot(message: &Event, now: f64) -> Result<Event, InvalidFrame> {
    let flag = |key, default| message.get(key).map_or(default, truthy);
    let prompt = message.get("prompt_detected").cloned().unwrap_or_default();
    if !(prompt.is_null() || prompt.is_object()) {
        return invalid("prompt_detected", "not an object");
    }
    let raw_tail = message.get("raw_tail").cloned().unwrap_or_default();
    if !(raw_tail.is_null() || raw_tail.is_string()) {
        return invalid("raw_tail", "not a text");
    }
    let entries = [
        ("type", "snapshot".into()),
        ("screen", text(message, "screen")),
        ("cursor", cursor(message.get("cursor"))?),
        ("cols", safe_int(message.get("cols"), 80, Some(1)).into()),
        ("rows", safe_int(message.get("rows"), 25, Some(1)).into()),
        ("screen_hash", text(message, "screen_hash")),
        ("cursor_at_end", flag("cursor_at_end", true).into()),
        (
            "has_trailing_space",
            flag("has_trailing_space", false).into(),
        ),
        ("prompt_detected", prompt),
        ("raw_tail", raw_tail),
        ("ts", safe_float(message.get("ts"), now).into()),
        ("chunks_read", counter(message.get("chunks_read"))),
        ("bytes_read", counter(message.get("bytes_read"))),
    ];
    Ok(entries
        .map(|(k, v)| (k.to_owned(), v))
        .into_iter()
        .collect())
}

fn analysis(message: &Event, now: f64) -> Event {
    let entries = [
        ("type", "analysis".into()),
        ("formatted", text(message, "formatted")),
        ("raw", message.get("raw").cloned().unwrap_or_default()),
        ("ts", safe_float(message.get("ts"), now).into()),
    ];
    entries
        .map(|(k, v)| (k.to_owned(), v))
        .into_iter()
        .collect()
}

/// A frame ready to pass on.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum WorkerFrame {
    /// The whole screen.
    Snapshot(Event),
    /// What the worker makes of the screen.
    Analysis(Event),
    /// Anything the worker says about itself.
    Status(Event),
}

/// Checks and rebuilds a frame. `Ok(None)` is a type workers have no business
/// sending.
pub(super) fn build(message: Event, now: f64) -> Result<Option<WorkerFrame>, InvalidFrame> {
    if !message.values().all(is_finite) {
        return invalid("frame", "not a finite number");
    }
    let kind = message.get("type").and_then(Value::as_str);
    Ok(Some(match kind {
        Some("snapshot") => WorkerFrame::Snapshot(snapshot(&message, now)?),
        Some("analysis") => WorkerFrame::Analysis(analysis(&message, now)),
        Some("status") => {
            let mut status = message;
            status.entry("ts").or_insert_with(|| now.into());
            WorkerFrame::Status(status)
        }
        _ => return Ok(None),
    }))
}
