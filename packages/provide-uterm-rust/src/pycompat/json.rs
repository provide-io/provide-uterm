// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython`-exact `json.dumps` / `json.loads` over [`serde_json::Value`].

use std::borrow::Cow;
use std::fmt::Write as _;

use serde_json::{Map, Number, Value};

use super::repr::float_repr;

/// Keyword arguments of `json.dumps`. [`Default`] matches a bare
/// `json.dumps(value)` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DumpsOptions {
    /// Sort object keys by code point.
    pub sort_keys: bool,
    /// Escape every non-ASCII character (and DEL) as `\uXXXX`.
    pub ensure_ascii: bool,
    /// Separator between items.
    pub item_separator: &'static str,
    /// Separator between a key and its value.
    pub key_separator: &'static str,
}

impl DumpsOptions {
    /// `json.dumps(value)`.
    pub const PYTHON_DEFAULT: Self = Self {
        sort_keys: false,
        ensure_ascii: true,
        item_separator: ", ",
        key_separator: ": ",
    };
    /// `json.dumps(value, separators=(",", ":"))`.
    pub const COMPACT: Self = Self {
        item_separator: ",",
        key_separator: ":",
        ..Self::PYTHON_DEFAULT
    };
    /// `json.dumps(value, sort_keys=True, separators=(",", ":"))` — the bytes
    /// identity signatures are computed over.
    pub const CANONICAL: Self = Self {
        sort_keys: true,
        ..Self::COMPACT
    };
    /// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))` — the
    /// control-frame wire form.
    pub const WIRE: Self = Self {
        ensure_ascii: false,
        ..Self::COMPACT
    };
}

impl Default for DumpsOptions {
    fn default() -> Self {
        Self::PYTHON_DEFAULT
    }
}

/// Serialises `value` exactly as `CPython`'s `json.dumps` would.
#[must_use]
pub fn dumps(value: &Value, options: &DumpsOptions) -> String {
    let mut out = String::new();
    write_value(&mut out, value, options);
    out
}

/// [`dumps`] for a bare object.
#[must_use]
pub fn dumps_map(map: &Map<String, Value>, options: &DumpsOptions) -> String {
    let mut out = String::new();
    write_map(&mut out, map, options);
    out
}

/// A float as `json.dumps` writes it: `repr()`, except that the non-finite
/// values are spelled `NaN`, `Infinity` and `-Infinity`.
#[must_use]
pub fn json_float(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else {
        float_repr(value)
    }
}

/// Parses JSON the way the reference and Go decoders do.
///
/// `serde_json` refuses a lone UTF-16 surrogate escape (`"\ud800"`), which
/// both other decoders accept. Such an escape is replaced with U+FFFD — Go's
/// choice, since a Rust `String` cannot hold a surrogate either. Nesting
/// deeper than 127 containers is an error.
///
/// # Errors
///
/// When `text` is not valid JSON or nests too deeply.
pub fn loads(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(&replace_lone_surrogates(text))
}

/// Rewrites lone `\uD800`–`\uDFFF` escapes as `\ufffd`.
pub(crate) fn replace_lone_surrogates(text: &str) -> Cow<'_, str> {
    if !text.contains("\\ud") && !text.contains("\\uD") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((plain, escape)) = rest.find('\\').and_then(|at| rest.split_at_checked(at)) {
        out.push_str(plain);
        let after = escape.split_at_checked(6).map(|(_, after)| after);
        let taken = match escaped_unit(escape) {
            Some(0xd800..=0xdbff)
                if matches!(after.and_then(escaped_unit), Some(0xdc00..=0xdfff)) =>
            {
                12
            }
            Some(0xd800..=0xdfff) => {
                out.push_str("\\ufffd");
                rest = after.unwrap_or_default();
                continue;
            }
            // Any other escape is two characters as far as this scan cares;
            // what follows the backslash may be multi-byte in invalid input.
            _ => escape.chars().take(2).map(char::len_utf8).sum(),
        };
        let (kept, tail) = escape.split_at_checked(taken).unwrap_or((escape, ""));
        out.push_str(kept);
        rest = tail;
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The code unit of a `\uXXXX` escape at the start of `text`.
fn escaped_unit(text: &str) -> Option<u32> {
    let hex = text.strip_prefix("\\u")?.get(..4)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn write_value(out: &mut String, value: &Value, options: &DumpsOptions) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(out, number),
        Value::String(text) => write_string(out, text, options.ensure_ascii),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(options.item_separator);
                }
                write_value(out, item, options);
            }
            out.push(']');
        }
        Value::Object(map) => write_map(out, map, options),
    }
}

fn write_map(out: &mut String, map: &Map<String, Value>, options: &DumpsOptions) {
    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
    if options.sort_keys {
        // UTF-8 byte order is code-point order, which is Python's str order.
        entries.sort_unstable_by_key(|(key, _)| *key);
    }
    out.push('{');
    for (i, (key, value)) in entries.into_iter().enumerate() {
        if i > 0 {
            out.push_str(options.item_separator);
        }
        write_string(out, key, options.ensure_ascii);
        out.push_str(options.key_separator);
        write_value(out, value, options);
    }
    out.push('}');
}

/// A literal with a fraction or exponent is a Python `float` and re-renders
/// through `repr()`; anything else is an `int` and is written as-is.
fn write_number(out: &mut String, number: &Number) {
    let literal = number.to_string();
    if literal.contains(['.', 'e', 'E']) {
        match literal.parse::<f64>() {
            Ok(value) => out.push_str(&json_float(value)),
            Err(_) => out.push_str(&literal),
        }
    } else if literal == "-0" {
        // `json.loads("-0")` is the int 0, which has no sign.
        out.push('0');
    } else {
        out.push_str(&literal);
    }
}

fn write_string(out: &mut String, text: &str, ensure_ascii: bool) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(ch),
            c if c >= ' ' && !ensure_ascii => out.push(c),
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    // Writing to a String cannot fail.
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}
