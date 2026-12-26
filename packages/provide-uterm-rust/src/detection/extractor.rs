// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Key/value extraction from screen text.

use serde_json::{json, Map, Value};

use super::compat::{py_truthy, py_type_name, str_or};
use super::limits::{MAX_KV_FIELDS, MAX_SCREEN_BYTES};
use super::pattern::compile_py_regex;
use crate::pycompat::{int_text, parse_float, repr_value, str_value, strip, truthy};

/// Extract and validate data per `kv_config` (one field config, a list of
/// them, or null). `None` when nothing was extracted.
#[must_use]
pub fn extract_kv(screen: &str, kv_config: &Value) -> Option<Map<String, Value>> {
    extract_kv_with_validation(screen, kv_config, true)
}

/// [`extract_kv`] with validation (the `_validation` entry) optional.
pub fn extract_kv_with_validation(
    screen: &str,
    kv_config: &Value,
    run_validation: bool,
) -> Option<Map<String, Value>> {
    if screen.len() > MAX_SCREEN_BYTES {
        return None;
    }
    let configs: Vec<&Map<String, Value>> = match kv_config {
        Value::Object(cfg) if cfg.contains_key("field") => vec![cfg],
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_object)
            .take(MAX_KV_FIELDS)
            .collect(),
        _ => return None,
    };
    let mut extracted = Map::new();
    for config in &configs {
        if let Some((name, value)) = extract_single_field(screen, config) {
            extracted.insert(name, value);
        }
    }
    if extracted.is_empty() {
        return None;
    }
    if run_validation {
        let validation = validate_extracted(&extracted, &configs);
        extracted.insert("_validation".into(), validation);
    }
    Some(extracted)
}

fn extract_single_field(screen: &str, config: &Map<String, Value>) -> Option<(String, Value)> {
    let name = config.get("field").filter(|name| truthy(name));
    let name = str_value(name?);
    let pattern = str_or(config, "regex", "");
    if pattern.is_empty() {
        return None;
    }
    let re = compile_py_regex(pattern, "mi").ok()?;
    // Screen buffers carry scroll history: the last match is the newest.
    let captures = re.captures_iter(screen).last()?;
    let text = captures.get(1).or_else(|| captures.get(0))?.as_str();
    let value = convert_type(text, str_or(config, "type", "string"))?;
    Some((name, value))
}

/// Python's type conversion; `None` where it would raise. Non-finite floats
/// have no JSON form and count as failures.
pub(super) fn convert_type(text: &str, target: &str) -> Option<Value> {
    let text = strip(text);
    match target {
        // One past 64 bits has no form here and counts as a failure, too.
        "int" => int_text(&text.replace(',', ""))?
            .parse::<i64>()
            .ok()
            .map(Value::from),
        "float" => {
            let f = parse_float(&text.replace(',', ""))?;
            serde_json::Number::from_f64(f).map(Value::Number)
        }
        "bool" => match text.to_lowercase().as_str() {
            "true" | "yes" | "y" | "1" | "on" => Some(Value::Bool(true)),
            "false" | "no" | "n" | "0" | "off" => Some(Value::Bool(false)),
            _ => None,
        },
        _ => Some(Value::String(text.to_owned())),
    }
}

/// `{"valid": bool, "errors": [..]}` with the reference's error strings.
pub(super) fn validate_extracted(
    extracted: &Map<String, Value>,
    configs: &[&Map<String, Value>],
) -> Value {
    let mut errors = Vec::new();
    let empty = Map::new();
    for cfg in configs {
        let Some(field) = cfg.get("field").and_then(Value::as_str) else {
            continue;
        };
        let rules = cfg
            .get("validate")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let Some(value) = extracted.get(field) else {
            if py_truthy(cfg.get("required")) {
                errors.push(format!("{field}: required but not found"));
            }
            continue;
        };
        match str_or(cfg, "type", "string") {
            kind @ ("int" | "float") => validate_numeric(field, value, rules, &mut errors, kind),
            "string" => validate_string(field, value, rules, &mut errors),
            _ => {}
        }
    }
    json!({"valid": errors.is_empty(), "errors": errors})
}

fn validate_numeric(
    field: &str,
    value: &Value,
    rules: &Map<String, Value>,
    errors: &mut Vec<String>,
    kind: &str,
) {
    let number = match value {
        Value::Number(n) if n.is_f64() == (kind == "float") => n.as_f64(),
        // `bool` is a kind of `int`.
        Value::Bool(yes) if kind == "int" => Some(f64::from(u8::from(*yes))),
        _ => None,
    };
    let Some(number) = number else {
        errors.push(format!(
            "{field}: expected {kind}, got {}",
            py_type_name(value)
        ));
        return;
    };
    let bound = |key| rules.get(key).and_then(|b| b.as_f64().map(|f| (b, f)));
    if let Some((raw, min)) = bound("min") {
        if number < min {
            errors.push(format!(
                "{field}: value {} below min {}",
                str_value(value),
                str_value(raw)
            ));
        }
    }
    if let Some((raw, max)) = bound("max") {
        if number > max {
            errors.push(format!(
                "{field}: value {} exceeds max {}",
                str_value(value),
                str_value(raw)
            ));
        }
    }
}

fn validate_string(
    field: &str,
    value: &Value,
    rules: &Map<String, Value>,
    errors: &mut Vec<String>,
) {
    let Some(s) = value.as_str() else {
        errors.push(format!(
            "{field}: expected string, got {}",
            py_type_name(value)
        ));
        return;
    };
    if let Some(pattern) = rules.get("pattern").and_then(Value::as_str) {
        // Python re.match: must match at position 0, with no flags.
        let at_start = compile_py_regex(pattern, "")
            .ok()
            .and_then(|re| re.find(s).map(|m| m.start() == 0))
            .unwrap_or(false);
        if !at_start {
            errors.push(format!(
                "{field}: value '{s}' does not match pattern {pattern}"
            ));
        }
    }
    if let Some(allowed) = rules.get("allowed_values") {
        let found = allowed
            .as_array()
            .is_some_and(|a| a.iter().any(|item| item.as_str() == Some(s)));
        if !found {
            errors.push(format!(
                "{field}: value '{s}' not in allowed values {}",
                repr_value(allowed)
            ));
        }
    }
}
