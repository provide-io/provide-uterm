// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Per-event helpers of the event bus: screen extraction and byte fitting.

use std::io;

use serde_json::{Map, Value};

use super::Event;
use crate::pycompat::{float_repr, str_repr};

/// Deepest nesting rendered when a non-string screen is stringified.
const MAX_REPR_DEPTH: usize = 32;

/// `data.screen` as Python `str()` would give it, cut to `max_chars`.
pub(super) fn screen_text(event: &Event, max_chars: usize) -> String {
    let screen = event.get("data").and_then(|d| d.get("screen"));
    match screen {
        None => String::new(),
        Some(Value::String(s)) => s.chars().take(max_chars).collect(),
        Some(other) => {
            let mut out = String::new();
            repr(other, 0, max_chars, &mut out);
            out.chars().take(max_chars).collect()
        }
    }
}

/// Python `str(value or "")` of a JSON field: empty for an absent or falsy one.
pub(in crate::hub) fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(Value::Array(a)) if a.is_empty() => String::new(),
        Some(Value::Object(o)) if o.is_empty() => String::new(),
        other => py_text(other),
    }
}

/// Python `str(message.get(key, ""))`: empty only for an absent field.
pub(in crate::hub) fn py_text(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => {
            let mut out = String::new();
            repr(other, 0, usize::MAX, &mut out);
            out
        }
    }
}

/// Python `repr` of a JSON value, stopping once `out` is long enough.
fn repr(value: &Value, depth: usize, max: usize, out: &mut String) {
    if out.len() >= max.saturating_mul(4) || depth > MAX_REPR_DEPTH {
        return;
    }
    match value {
        Value::Null => out.push_str("None"),
        Value::Bool(true) => out.push_str("True"),
        Value::Bool(false) => out.push_str("False"),
        Value::Number(n) => {
            let text = n.to_string();
            match n.as_f64() {
                Some(f) if text.contains(['.', 'e', 'E']) => out.push_str(&float_repr(f)),
                _ => out.push_str(&text),
            }
        }
        Value::String(s) => out.push_str(&str_repr(s)),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                repr(item, depth + 1, max, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&str_repr(key));
                out.push_str(": ");
                repr(item, depth + 1, max, out);
            }
            out.push('}');
        }
    }
}

struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Compact UTF-8 JSON size; an unserializable event counts as oversized.
fn size(item: &Event) -> usize {
    let mut counter = Counter(0);
    match serde_json::to_writer(&mut counter, item) {
        Ok(()) => counter.0,
        Err(_) => usize::MAX,
    }
}

/// The queued form of an event (`worker_id` plus its keys) within
/// `max_bytes`, keeping the newest terminal text (Python
/// `_fit_item_to_bytes`). `None` when it cannot be made to fit.
pub(super) fn fit(worker_id: &str, event: &Event, max_bytes: usize) -> Option<(Event, usize)> {
    let mut item = Map::new();
    item.insert("worker_id".to_owned(), Value::from(worker_id));
    item.extend(event.iter().map(|(k, v)| (k.clone(), v.clone())));
    let full = size(&item);
    if full <= max_bytes {
        return Some((item, full));
    }
    let kind = item.get("type").and_then(Value::as_str);
    let snapshot = kind == Some("snapshot");
    let field = match kind {
        Some("term") => "data",
        Some("snapshot") => "screen",
        _ => "formatted",
    };
    let data = item.get_mut("data")?.as_object_mut()?;
    let text = data.get(field)?.as_str()?.to_owned();
    if snapshot && data.contains_key("raw_tail") {
        data.insert("raw_tail".to_owned(), Value::from(""));
    }

    // Binary search for the longest suffix, in bytes, that still fits.
    let (mut low, mut high) = (0, text.len().min(max_bytes));
    let mut best = None;
    while low <= high {
        let keep = low + (high - low) / 2;
        let mut start = text.len() - keep;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let suffix = text.get(start..).unwrap_or_default();
        item.get_mut("data")?
            .as_object_mut()?
            .insert(field.to_owned(), Value::from(suffix));
        let candidate = size(&item);
        if candidate <= max_bytes {
            best = Some((item.clone(), candidate));
            low = keep + 1;
        } else if keep == 0 {
            break;
        } else {
            high = keep - 1;
        }
    }
    best
}
