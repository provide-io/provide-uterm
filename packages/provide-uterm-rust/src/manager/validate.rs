// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Validation of what a worker reports about itself, by the rules of the
//! reference's Pydantic models: text that spells a number is a number, and
//! anything else of the wrong type is refused, field by field.

use serde_json::{json, Value};

use super::models::{object, truncate, Object};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Text,
    Integer,
    Float,
    Rows,
}

/// A field, its type, and whether it may be `null`.
pub(super) type Field = (&'static str, Kind, bool);

/// What `POST /agent/{id}/register` may set, in the model's order.
pub(super) const REGISTER_FIELDS: [Field; 15] = [
    ("session_id", Kind::Text, true),
    ("state", Kind::Text, false),
    ("pid", Kind::Integer, true),
    ("started_at", Kind::Float, true),
    ("stopped_at", Kind::Float, true),
    ("completed_at", Kind::Float, true),
    ("error_message", Kind::Text, true),
    ("error_type", Kind::Text, true),
    ("error_timestamp", Kind::Float, true),
    ("exit_reason", Kind::Text, true),
    ("last_action", Kind::Text, true),
    ("last_action_time", Kind::Float, true),
    ("status_reported_at", Kind::Float, true),
    ("recent_actions", Kind::Rows, false),
    ("respawned_from", Kind::Text, true),
];

/// What `POST /agent/{id}/status` reads, in the model's order.
pub(super) const STATUS_FIELDS: [Field; 13] = [
    ("reported_at", Kind::Float, true),
    ("last_manager_command_seq", Kind::Integer, true),
    ("pid", Kind::Integer, true),
    ("state", Kind::Text, true),
    ("started_at", Kind::Float, true),
    ("stopped_at", Kind::Float, true),
    ("last_action", Kind::Text, true),
    ("last_action_time", Kind::Float, true),
    ("error_message", Kind::Text, true),
    ("error_type", Kind::Text, true),
    ("error_timestamp", Kind::Float, true),
    ("exit_reason", Kind::Text, true),
    ("recent_actions", Kind::Rows, true),
];

/// A Pydantic error: its type and its message.
type Problem = (&'static str, &'static str);

const NOT_TEXT: Problem = ("string_type", "Input should be a valid string");
const NOT_INTEGER: Problem = ("int_type", "Input should be a valid integer");
const FRACTIONAL: Problem = (
    "int_from_float",
    "Input should be a valid integer, got a number with a fractional part",
);
const UNREADABLE_INTEGER: Problem = (
    "int_parsing",
    "Input should be a valid integer, unable to parse string as an integer",
);
const OVERSIZED_INTEGER: Problem = (
    "int_parsing_size",
    "Unable to parse input string as an integer, exceeded maximum size",
);
const NOT_FLOAT: Problem = ("float_type", "Input should be a valid number");
const UNREADABLE_FLOAT: Problem = (
    "float_parsing",
    "Input should be a valid number, unable to parse string as a number",
);
const NOT_LIST: Problem = ("list_type", "Input should be a valid list");
const NOT_OBJECT: Problem = ("dict_type", "Input should be a valid dictionary");

/// Checks the `fields` present in `data` and replaces each with its value in
/// the field's own type. Other keys are left alone.
///
/// # Errors
///
/// Every problem found, as `{"type", "loc", "msg"}` objects. They name fields
/// and never quote the values submitted.
pub(super) fn validate(data: &mut Object, fields: &[Field]) -> Result<(), Vec<Object>> {
    let mut problems = Vec::new();
    for &(name, kind, nullable) in fields {
        let Some(value) = data.get_mut(name) else {
            continue;
        };
        if value.is_null() && nullable {
            continue;
        }
        let read = match kind {
            Kind::Text if value.is_string() => continue,
            Kind::Text => Err(NOT_TEXT),
            Kind::Integer => read_integer(value).map(Value::from),
            // JSON has no infinities or NaN; they become `null`, which is how
            // the reference writes them out.
            Kind::Float => read_float(value).map(Value::from),
            Kind::Rows => match value.as_array() {
                None => Err(NOT_LIST),
                Some(rows) => {
                    let bad = rows.iter().enumerate().filter(|(_, row)| !row.is_object());
                    problems.extend(bad.map(|(i, _)| describe(NOT_OBJECT, &json!([name, i]))));
                    continue;
                }
            },
        };
        match read {
            Ok(read) => *value = read,
            Err(problem) => problems.push(describe(problem, &json!([name]))),
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

fn describe((kind, message): Problem, location: &Value) -> Object {
    object! {"type": kind, "loc": location, "msg": message}
}

fn read_integer(value: &Value) -> Result<i64, Problem> {
    match value {
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(integer), _) => Ok(integer),
            (None, Some(float)) if float.fract() != 0.0 => Err(FRACTIONAL),
            (None, Some(float)) if float.abs() < 2_f64.powi(63) => Ok(truncate(float)),
            // Python's integers go on past 64 bits; no field here needs to.
            _ => Err(OVERSIZED_INTEGER),
        },
        Value::String(text) => parse_integer(text.trim()),
        _ => Err(NOT_INTEGER),
    }
}

/// Digits with an optional sign, underscores between them, and any number of
/// zeros after a decimal point.
fn parse_integer(text: &str) -> Result<i64, Problem> {
    let integer = match text.split_once('.') {
        Some((integer, zeros)) if !zeros.is_empty() && zeros.bytes().all(|b| b == b'0') => integer,
        Some(_) => return Err(UNREADABLE_INTEGER),
        None => text,
    };
    let digits = without_underscores(integer).ok_or(UNREADABLE_INTEGER)?;
    let unsigned = digits.strip_prefix(['+', '-']).unwrap_or(&digits);
    if unsigned.is_empty() || !unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UNREADABLE_INTEGER);
    }
    // Only the size can be wrong by now.
    digits.parse().map_err(|_| OVERSIZED_INTEGER)
}

fn read_float(value: &Value) -> Result<f64, Problem> {
    match value {
        Value::Bool(flag) => Ok(f64::from(u8::from(*flag))),
        Value::Number(number) => number.as_f64().ok_or(NOT_FLOAT),
        Value::String(text) => without_underscores(text.trim())
            .and_then(|text| text.parse().ok())
            .ok_or(UNREADABLE_FLOAT),
        _ => Err(NOT_FLOAT),
    }
}

/// Drops single underscores inside a number; any other use is not a number.
fn without_underscores(text: &str) -> Option<String> {
    let misplaced = text.starts_with('_') || text.ends_with('_') || text.contains("__");
    (!misplaced).then(|| text.replace('_', ""))
}

/// Whether Python takes `value` for false.
pub(super) fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}
