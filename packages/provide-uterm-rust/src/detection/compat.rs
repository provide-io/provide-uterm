// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python semantics for the values found in decoded snapshots and patterns.

use serde_json::{Map, Value};

/// Python's `str.isspace` set: Unicode white space plus U+001C..U+001F.
pub(super) fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `str.strip()`.
pub(super) fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// Python's `bool(x)` for JSON values; `None` stands for an absent key.
pub(super) fn py_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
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
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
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

/// Python's `str(float)`.
pub(super) fn py_float_repr(f: f64) -> String {
    if !f.is_finite() {
        return if f.is_nan() {
            "nan".into()
        } else if f > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    if f != 0.0 && !(1e-4..1e16).contains(&f.abs()) {
        let sci = format!("{f:e}");
        if let Some((mantissa, exp)) = sci.split_once('e') {
            let (sign, digits) = exp.strip_prefix('-').map_or(('+', exp), |d| ('-', d));
            return format!("{mantissa}e{sign}{digits:0>2}");
        }
    }
    format!("{f:?}")
}

/// Python's `str(value)` as it appears inside an f-string.
pub(super) fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) if n.is_f64() => n.as_f64().map_or_else(|| n.to_string(), py_float_repr),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Python's `str(list)` for `allowed_values` diagnostics.
pub(super) fn py_list(v: &Value) -> String {
    let Value::Array(items) = v else {
        return py_str(v);
    };
    let parts: Vec<String> = items
        .iter()
        .map(|item| match item {
            Value::String(s) => format!("'{s}'"),
            other => py_str(other),
        })
        .collect();
    format!("[{}]", parts.join(", "))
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
