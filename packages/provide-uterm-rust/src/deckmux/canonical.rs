// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! CPython-compatible `json.dumps` (`ensure_ascii=True`), for the identity
//! HMAC canonical string and the presence size cap.
//!
//! Private to DeckMux; to be folded into `pycompat`.

use std::fmt::Write as _;

use serde_json::{Number, Value};

/// Item and key separators plus key ordering for one `json.dumps` call.
#[derive(Clone, Copy)]
pub(super) struct Style {
    item: &'static str,
    key: &'static str,
    sort_keys: bool,
}

/// `json.dumps(v, sort_keys=True, separators=(",", ":"))`.
pub(super) const COMPACT_SORTED: Style = Style {
    item: ",",
    key: ":",
    sort_keys: true,
};

/// `json.dumps(v)` with default separators.
pub(super) const DEFAULT: Style = Style {
    item: ", ",
    key: ": ",
    sort_keys: false,
};

/// Serialize an object the way CPython would.
pub(super) fn dumps_object(map: &serde_json::Map<String, Value>, style: Style) -> String {
    let mut out = String::new();
    write_object(&mut out, map, style);
    out
}

fn write_value(out: &mut String, value: &Value, style: Style) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => out.push_str(&number_repr(n)),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item);
                }
                write_value(out, item, style);
            }
            out.push(']');
        }
        Value::Object(map) => write_object(out, map, style),
    }
}

fn write_object(out: &mut String, map: &serde_json::Map<String, Value>, style: Style) {
    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
    if style.sort_keys {
        // UTF-8 byte order is code-point order, which is Python's str order.
        entries.sort_by(|a, b| a.0.cmp(b.0));
    }
    out.push('{');
    for (i, (key, value)) in entries.into_iter().enumerate() {
        if i > 0 {
            out.push_str(style.item);
        }
        write_string(out, key);
        out.push_str(style.key);
        write_value(out, value, style);
    }
    out.push('}');
}

fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    // Writing to a String cannot fail.
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// What `json.dumps(json.loads(text))` prints for a number token: integers
/// keep every digit, anything with a fraction or exponent is a Python float.
pub(super) fn number_repr(n: &Number) -> String {
    let text = n.to_string();
    if !text.contains(['.', 'e', 'E']) {
        return if text == "-0" { "0".to_owned() } else { text };
    }
    match text.parse::<f64>() {
        Ok(f) => float_repr(f),
        Err(_) => text,
    }
}

/// CPython `float.__repr__` as `json.dumps` emits it.
pub(super) fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_owned();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    // `{:e}` yields the shortest round-tripping digit count: "-1.25e-7".
    let mut sci = format!("{f:e}");
    let digits = sci
        .split('e')
        .next()
        .map_or(0, |m| m.bytes().filter(u8::is_ascii_digit).count());
    // Between two equally short candidates CPython takes the one nearest the
    // exact value, ties to even; fixed-precision formatting rounds that way.
    let nearest = format!("{f:.*e}", digits.saturating_sub(1));
    if nearest.parse::<f64>() == Ok(f) {
        sci = nearest;
    }
    let Some((mantissa, exponent)) = sci.split_once('e') else {
        return sci;
    };
    let Ok(exp) = exponent.parse::<i32>() else {
        return sci;
    };
    if !(-4..16).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exp.unsigned_abs());
    }
    // Below 1e16 a double's spacing keeps the point inside or right after the
    // digits, so the decimal places follow from the digit count.
    let decimals = usize::try_from(digits as i32 - 1 - exp).unwrap_or(0);
    let fixed = format!("{f:.decimals$}");
    if fixed.contains('.') {
        fixed
    } else {
        fixed + ".0"
    }
}
