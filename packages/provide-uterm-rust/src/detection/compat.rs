// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python semantics for the values found in decoded snapshots and patterns.

use serde_json::{Map, Value};

use crate::pycompat::{parse_int, truthy};

/// Python's `bool(x)` for JSON values; `None` stands for an absent key.
pub(super) fn py_truthy(v: Option<&Value>) -> bool {
    v.is_some_and(truthy)
}

/// Truncate toward zero, saturating at the bounds (NaN becomes 0).
// The saturating float cast is exactly the wanted conversion.
#[allow(clippy::cast_possible_truncation)]
pub(super) fn trunc_i64(f: f64) -> i64 {
    f as i64
}

/// Python's `int(value or 0)` with failures falling back to 0.
pub(super) fn py_int_or_0(v: Option<&Value>) -> i64 {
    if !py_truthy(v) {
        return 0;
    }
    match v {
        Some(Value::Bool(_)) => 1,
        // Floats truncate toward zero.
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|_| n.is_f64()).map(trunc_i64))
            .unwrap_or(0),
        Some(Value::String(s)) => parse_int(s).unwrap_or(0),
        _ => 0,
    }
}

/// The string at `key`, or `def` when absent or not a string.
pub(super) fn str_or<'a>(map: &'a Map<String, Value>, key: &str, def: &'a str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or(def)
}

/// `bool(map.get(key, True))`.
pub(super) fn bool_default_true(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_none_or(|v| py_truthy(Some(v)))
}

/// Python's `type(value).__name__`.
pub(super) fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}
