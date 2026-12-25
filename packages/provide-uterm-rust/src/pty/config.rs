// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a `connector_config` mapping. Values are coerced as the reference
//! coerces them, but a value of the wrong type is an error rather than an
//! absence: `run_as: 1000` silently ignored would run the child as the server.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use thiserror::Error;

use super::TerminalSize;
use crate::pycompat::str_repr;

/// The largest uid or gid. The one after it is -1 to the kernel, "leave this id
/// alone", which in a privilege drop means "stay root".
pub(super) const MAX_ID: u32 = u32::MAX - 1;

/// A connector configuration that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// Keys the connector does not have.
    #[error("unknown config keys for {connector}: [{}]", quoted(.keys))]
    UnknownKeys {
        /// Which connector.
        connector: &'static str,
        /// The keys, sorted.
        keys: Vec<String>,
    },
    /// A required key is absent.
    #[error("{connector} requires '{key}' in connector_config")]
    Missing {
        /// Which connector.
        connector: &'static str,
        /// The key.
        key: &'static str,
    },
    /// A value has the wrong type.
    #[error("{key} must be {expected}")]
    WrongType {
        /// The key.
        key: String,
        /// What it should hold.
        expected: &'static str,
    },
    /// A number is outside its range.
    #[error("{key} must be between {min} and {max}")]
    OutOfRange {
        /// The key.
        key: &'static str,
        /// Smallest accepted value.
        min: i64,
        /// Largest accepted value.
        max: i64,
    },
    /// A uid or gid no user or group can have.
    #[error("{kind} must be an integer from 0 to {MAX_ID}; got {value}")]
    InvalidId {
        /// `uid` or `gid`.
        kind: &'static str,
        /// The value, as Python shows it.
        value: String,
    },
    /// An input mode nobody defined.
    #[error("invalid {what} {}: must be one of ['hijack', 'open']", str_repr(.value))]
    InvalidMode {
        /// `input_mode` for a configuration, `mode` for a request.
        what: &'static str,
        /// The mode asked for.
        value: String,
    },
    /// A capture socket mode that is not a whole number.
    #[error("capture socket mode must be an integer: 0o600 or 0o660")]
    SocketModeType,
    /// A capture socket mode other than the two allowed.
    #[error("capture socket mode must be 0o600 or 0o660, got: {}", oct(*.0))]
    SocketMode(i64),
}

fn quoted(keys: &[String]) -> String {
    let quoted: Vec<_> = keys.iter().map(|key| str_repr(key)).collect();
    quoted.join(", ")
}

/// `value` as Python's `oct()` writes it.
fn oct(value: i64) -> String {
    let sign = if value < 0 { "-" } else { "" };
    format!("{sign}0o{:o}", value.unsigned_abs())
}

pub(super) fn check_keys(
    connector: &'static str,
    config: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), ConfigError> {
    let mut keys: Vec<String> = config
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .cloned()
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    keys.sort_unstable();
    Err(ConfigError::UnknownKeys { connector, keys })
}

fn wrong_type(key: &str, expected: &'static str) -> ConfigError {
    ConfigError::WrongType {
        key: key.into(),
        expected,
    }
}

/// Removes a string that must be there.
pub(super) fn take_required(
    connector: &'static str,
    config: &mut Map<String, Value>,
    key: &'static str,
) -> Result<String, ConfigError> {
    match config.remove(key) {
        None => Err(ConfigError::Missing { connector, key }),
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(wrong_type(key, "a string")),
    }
}

/// Removes an optional string; null and empty mean absent.
pub(super) fn take_string(
    config: &mut Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ConfigError> {
    match config.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text).filter(|text| !text.is_empty())),
        Some(_) => Err(wrong_type(key, "a string")),
    }
}

/// Removes the command arguments. Scalars are written out as text.
pub(super) fn take_args(config: &mut Map<String, Value>) -> Result<Vec<String>, ConfigError> {
    let expected = || wrong_type("args", "a list of strings");
    match config.remove("args") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                Value::String(text) => Ok(text),
                Value::Number(number) => Ok(number.to_string()),
                _ => Err(expected()),
            })
            .collect(),
        Some(_) => Err(expected()),
    }
}

/// Removes the extra environment.
pub(super) fn take_env(
    config: &mut Map<String, Value>,
) -> Result<BTreeMap<String, String>, ConfigError> {
    match config.remove("env") {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(map)) => map
            .into_iter()
            .map(|(key, value)| match value {
                Value::String(text) => Ok((key, text)),
                _ => Err(wrong_type(
                    &format!("env value for {}", str_repr(&key)),
                    "a string",
                )),
            })
            .collect(),
        Some(_) => Err(wrong_type("env", "a map of strings")),
    }
}

/// The configured size, or that side of `otherwise`. Text is read as `int()`
/// reads it.
pub(super) fn size(
    config: &Map<String, Value>,
    otherwise: TerminalSize,
) -> Result<TerminalSize, ConfigError> {
    let side = |key: &str, default: u16| match config.get(key) {
        None | Some(Value::Null) => Ok(i64::from(default)),
        Some(value) => int(value).ok_or_else(|| wrong_type(key, "an integer")),
    };
    TerminalSize::new(
        side("cols", otherwise.cols())?,
        side("rows", otherwise.rows())?,
    )
}

/// Removes `run_as`, a user or an id. Unlike elsewhere empty is not absent:
/// whoever wrote it meant somebody, so it must not mean the server's user. Nor
/// is zero, which is root.
pub(super) fn take_run_as(config: &mut Map<String, Value>) -> Result<Option<String>, ConfigError> {
    match config.remove("run_as") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(Value::Number(id)) if id.is_i64() || id.is_u64() => Ok(Some(id.to_string())),
        Some(_) => Err(wrong_type("run_as", "a string or an integer")),
    }
}

/// An optional uid or gid, which only a whole number is.
pub(super) fn id(
    config: &Map<String, Value>,
    key: &str,
    kind: &'static str,
) -> Result<Option<u32>, ConfigError> {
    let value = match config.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(value) => value,
    };
    if let Some(id) = value.as_i64().and_then(valid_id) {
        return Ok(Some(id));
    }
    let value = match value {
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::String(text) => str_repr(text),
        Value::Array(_) => "a list".to_owned(),
        Value::Object(_) => "a mapping".to_owned(),
        Value::Null | Value::Number(_) => value.to_string(),
    };
    Err(ConfigError::InvalidId { kind, value })
}

/// `number` as a uid or gid, if it is one.
pub(super) fn valid_id(number: i64) -> Option<u32> {
    u32::try_from(number).ok().filter(|&id| id <= MAX_ID)
}

/// Python's `int(value)` for a JSON number or string that fits an `i64`.
pub(super) fn int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            // Exact below 2**63; past it the value is refused, not wrapped.
            let float = number.as_f64()?.trunc();
            #[allow(clippy::cast_possible_truncation)] // bounded on both sides just here
            (float.abs() < 2_f64.powi(63)).then_some(float as i64)
        }),
        Value::String(text) => parse_int(text),
        _ => None,
    }
}

/// Python's `int(text)`: surrounding space, a sign, and single underscores
/// between digits.
pub(super) fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let grouped = digits
        .split('_')
        .all(|group| !group.is_empty() && group.bytes().all(|b| b.is_ascii_digit()));
    if !grouped {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// Python's truth value.
pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}
