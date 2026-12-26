// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading decoded JSON the way the Python reference does.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::pycompat::strip;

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

/// `int(text)`: a base-ten literal, or `None` where `CPython` raises.
fn parse_int(text: &str) -> Option<i64> {
    let text = strip(text);
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let mut magnitude = 0i64;
    let mut after_digit = false;
    for c in digits.chars() {
        if c == '_' && after_digit {
            after_digit = false;
            continue;
        }
        // Built as a negative number, whose range is the wider one.
        magnitude = magnitude.saturating_mul(10).saturating_sub(digit(c)?);
        after_digit = true;
    }
    if !after_digit {
        return None;
    }
    Some(if text.starts_with('-') {
        magnitude
    } else {
        magnitude.saturating_neg()
    })
}

/// `float(text)`, or `None` where `CPython` raises. Infinities and what is no
/// number are floats too.
pub(crate) fn parse_float(text: &str) -> Option<f64> {
    let mut plain = String::with_capacity(text.len());
    let mut separated = false;
    for c in strip(text).chars() {
        let digit = digit(c);
        let after_digit = plain.ends_with(|c: char| c.is_ascii_digit());
        if separated && digit.is_none() || c == '_' && !after_digit {
            return None;
        }
        separated = c == '_';
        if let Some(digit) = digit {
            plain.push_str(&digit.to_string());
        } else if !separated {
            plain.push(c);
        }
    }
    (!separated).then(|| plain.parse().ok()).flatten()
}

/// The value of one Unicode decimal digit. They come in contiguous runs of ten
/// starting at zero, so it is the distance from the start of the run.
fn digit(c: char) -> Option<i64> {
    static DIGIT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\d$").ok());
    if let Some(value) = c.to_digit(10) {
        return Some(value.into());
    }
    let is_digit = |c: char| {
        let pattern = DIGIT.as_ref();
        pattern.is_some_and(|re| re.is_match(c.encode_utf8(&mut [0; 4])))
    };
    if !is_digit(c) {
        return None;
    }
    let run = (0..u32::from(c)).rev();
    let before = run
        .take_while(|&code| char::from_u32(code).is_some_and(is_digit))
        .count();
    i64::try_from(before % 10).ok()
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
        .collect()
}
