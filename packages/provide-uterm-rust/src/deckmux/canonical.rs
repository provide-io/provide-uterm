// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython`-compatible `json.dumps` (`ensure_ascii=True`), for the identity
//! HMAC canonical string and the presence size cap.
//!
//! Private to `DeckMux`; to be folded into `pycompat`.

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

/// Containers nested deeper than this are refused: the reference decoder's
/// control-frame depth limit.
pub(super) const MAX_DEPTH: usize = 32;

/// Serialize an object the way `CPython` would. `None` when it nests deeper
/// than [`MAX_DEPTH`] or the output would exceed `max_bytes`.
pub(super) fn dumps_object(
    map: &serde_json::Map<String, Value>,
    style: Style,
    max_bytes: usize,
) -> Option<String> {
    let mut writer = Writer::new(style, max_bytes);
    writer.object(map, 1)?;
    writer.finish()
}

/// [`dumps_object`] for any value.
pub(super) fn dumps_value(value: &Value, style: Style, max_bytes: usize) -> Option<String> {
    let mut writer = Writer::new(style, max_bytes);
    writer.value(value, 0)?;
    writer.finish()
}

struct Writer {
    out: String,
    style: Style,
    max_bytes: usize,
}

impl Writer {
    fn new(style: Style, max_bytes: usize) -> Self {
        Self {
            out: String::new(),
            style,
            max_bytes,
        }
    }

    fn finish(self) -> Option<String> {
        (self.out.len() <= self.max_bytes).then_some(self.out)
    }

    fn value(&mut self, value: &Value, depth: usize) -> Option<()> {
        // Stop early so an oversized value is never expanded in full.
        if self.out.len() > self.max_bytes {
            return None;
        }
        match value {
            Value::Null => self.out.push_str("null"),
            Value::Bool(true) => self.out.push_str("true"),
            Value::Bool(false) => self.out.push_str("false"),
            Value::Number(n) => self.out.push_str(&number_repr(n)),
            Value::String(s) => self.string(s)?,
            Value::Array(items) => {
                if depth >= MAX_DEPTH {
                    return None;
                }
                self.out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(self.style.item);
                    }
                    self.value(item, depth + 1)?;
                }
                self.out.push(']');
            }
            Value::Object(map) => self.object(map, depth + 1)?,
        }
        Some(())
    }

    fn object(&mut self, map: &serde_json::Map<String, Value>, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut entries: Vec<(&String, &Value)> = map.iter().collect();
        if self.style.sort_keys {
            // UTF-8 byte order is code-point order, which is Python's str order.
            entries.sort_by(|a, b| a.0.cmp(b.0));
        }
        self.out.push('{');
        for (i, (key, value)) in entries.into_iter().enumerate() {
            if i > 0 {
                self.out.push_str(self.style.item);
            }
            self.string(key)?;
            self.out.push_str(self.style.key);
            self.value(value, depth)?;
        }
        self.out.push('}');
        Some(())
    }

    fn string(&mut self, s: &str) -> Option<()> {
        if s.len() > self.max_bytes {
            return None;
        }
        write_string(&mut self.out, s);
        Some(())
    }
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

/// `CPython` `float.__repr__` as `json.dumps` emits it.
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
    let digits = i64::try_from(digits).unwrap_or(i64::MAX);
    let decimals = usize::try_from(digits - 1 - i64::from(exp)).unwrap_or(0);
    let fixed = format!("{f:.decimals$}");
    if fixed.contains('.') {
        fixed
    } else {
        fixed + ".0"
    }
}
