// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython`-exact `json.dumps` / `json.loads` over [`serde_json::Value`].

use std::borrow::Cow;
use std::fmt::Write as _;

use serde::de::Error as _;
use serde_json::{Map, Number, Value};

use super::repr::float_repr;

/// How many containers JSON from outside may have inside one another. It is
/// counted before anything is parsed.
pub const MAX_NESTING: usize = 64;

/// The most that `serde_json` parses into a [`Value`].
pub(crate) const PARSER_MAX_NESTING: usize = 127;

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

/// Bounds on one [`dumps_bounded`] call over an untrusted value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DumpsLimits {
    /// Most containers nested inside one another.
    pub max_depth: usize,
    /// Most bytes of output.
    pub max_bytes: usize,
}

impl DumpsLimits {
    const NONE: Self = Self {
        max_depth: usize::MAX,
        max_bytes: usize::MAX,
    };
}

/// Serialises `value` exactly as `CPython`'s `json.dumps` would.
#[must_use]
pub fn dumps(value: &Value, options: &DumpsOptions) -> String {
    // Without limits every write succeeds.
    dumps_bounded(value, options, DumpsLimits::NONE).unwrap_or_default()
}

/// [`dumps`] for a bare object.
#[must_use]
pub fn dumps_map(map: &Map<String, Value>, options: &DumpsOptions) -> String {
    dumps_map_bounded(map, options, DumpsLimits::NONE).unwrap_or_default()
}

/// [`dumps`], or `None` when the value nests deeper or its output is longer
/// than `limits` allow. An oversized value is never expanded in full.
#[must_use]
pub fn dumps_bounded(value: &Value, options: &DumpsOptions, limits: DumpsLimits) -> Option<String> {
    let mut writer = Writer::new(options, limits);
    writer.value(value, 0)?;
    writer.finish()
}

/// [`dumps_bounded`] for a bare object.
#[must_use]
pub fn dumps_map_bounded(
    map: &Map<String, Value>,
    options: &DumpsOptions,
    limits: DumpsLimits,
) -> Option<String> {
    let mut writer = Writer::new(options, limits);
    writer.map(map, 0)?;
    writer.finish()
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
/// choice, since a Rust `String` cannot hold a surrogate either.
///
/// # Errors
///
/// When `text` is not valid JSON or nests deeper than [`MAX_NESTING`].
pub fn loads(text: &str) -> serde_json::Result<Value> {
    check_nesting(text.as_bytes())?;
    loads_deep(text)
}

/// [`loads`] for a caller with a limit of its own, up to [`PARSER_MAX_NESTING`].
pub(crate) fn loads_deep(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(&replace_lone_surrogates(text))
}

/// Parses JSON from outside that may not have a lone surrogate either.
pub(crate) fn loads_strict(json: &[u8]) -> serde_json::Result<Value> {
    check_nesting(json)?;
    serde_json::from_slice(json)
}

fn check_nesting(json: &[u8]) -> serde_json::Result<()> {
    if nesting(json) > MAX_NESTING {
        return Err(serde_json::Error::custom("nested too deep"));
    }
    Ok(())
}

/// Deepest run of open brackets outside strings, without parsing.
pub(crate) fn nesting(json: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for &b in json {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// `text` with the numbers past every double that Python's `json` has names for
/// written as numbers, for each field to refuse in its own words. A `NaN` is
/// one of them here: there is no number to write it as.
pub(crate) fn spelled_out(text: &str) -> String {
    const NAMES: [(&str, &str); 3] = [
        ("NaN", " 1e999 "),
        ("Infinity", " 1e999 "),
        ("-Infinity", " -1e999 "),
    ];
    let mut out = String::with_capacity(text.len());
    let (mut rest, mut quoted) = (text, false);
    while let Some(next) = rest.chars().next() {
        let named = NAMES.iter().find(|(name, _)| rest.starts_with(name));
        let taken = if let Some((name, number)) = named.filter(|_| !quoted) {
            out.push_str(number);
            name.len()
        } else {
            quoted ^= next == '"';
            // What a backslash is before belongs to it.
            let characters = 1 + usize::from(next == '\\');
            let taken = rest.chars().take(characters).map(char::len_utf8).sum();
            out.push_str(rest.get(..taken).unwrap_or_default());
            taken
        };
        rest = rest.get(taken..).unwrap_or_default();
    }
    out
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

/// Whether `text` has an escape for half of a character, which Python reads and
/// cannot write as UTF-8.
pub(crate) fn has_lone_surrogate(text: &str) -> bool {
    matches!(replace_lone_surrogates(text), Cow::Owned(replaced) if replaced != text)
}

/// The code unit of a `\uXXXX` escape at the start of `text`.
fn escaped_unit(text: &str) -> Option<u32> {
    let hex = text.strip_prefix("\\u")?.get(..4)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

struct Writer<'a> {
    out: String,
    options: &'a DumpsOptions,
    limits: DumpsLimits,
}

/// Every method returns `None` once a limit is passed. `depth` is the number
/// of containers already open.
impl<'a> Writer<'a> {
    fn new(options: &'a DumpsOptions, limits: DumpsLimits) -> Self {
        Self {
            out: String::new(),
            options,
            limits,
        }
    }

    fn finish(self) -> Option<String> {
        (self.out.len() <= self.limits.max_bytes).then_some(self.out)
    }

    fn value(&mut self, value: &Value, depth: usize) -> Option<()> {
        // Stop early so an oversized value is never expanded in full.
        if self.out.len() > self.limits.max_bytes {
            return None;
        }
        match value {
            Value::Null => self.out.push_str("null"),
            Value::Bool(true) => self.out.push_str("true"),
            Value::Bool(false) => self.out.push_str("false"),
            Value::Number(number) => self.out.push_str(&json_number(number)),
            Value::String(text) => self.string(text)?,
            Value::Array(items) => {
                self.check_depth(depth)?;
                self.out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(self.options.item_separator);
                    }
                    self.value(item, depth + 1)?;
                }
                self.out.push(']');
            }
            Value::Object(map) => self.map(map, depth)?,
        }
        Some(())
    }

    fn map(&mut self, map: &Map<String, Value>, depth: usize) -> Option<()> {
        self.check_depth(depth)?;
        let mut entries: Vec<(&String, &Value)> = map.iter().collect();
        if self.options.sort_keys {
            // UTF-8 byte order is code-point order, which is Python's str order.
            entries.sort_unstable_by_key(|(key, _)| *key);
        }
        self.out.push('{');
        for (i, (key, value)) in entries.into_iter().enumerate() {
            if i > 0 {
                self.out.push_str(self.options.item_separator);
            }
            self.string(key)?;
            self.out.push_str(self.options.key_separator);
            self.value(value, depth + 1)?;
        }
        self.out.push('}');
        Some(())
    }

    /// Whether another container may open inside `depth` others.
    fn check_depth(&self, depth: usize) -> Option<()> {
        (depth < self.limits.max_depth).then_some(())
    }

    fn string(&mut self, text: &str) -> Option<()> {
        if text.len() > self.limits.max_bytes {
            return None;
        }
        write_string(&mut self.out, text, self.options.ensure_ascii);
        Some(())
    }
}

/// What `json.dumps(json.loads(literal))` writes for a number. A literal with
/// a fraction or exponent is a Python `float` and re-renders through
/// `repr()`; anything else is an `int` and is written as-is.
pub(crate) fn json_number(number: &Number) -> String {
    let literal = number.to_string();
    if literal.contains(['.', 'e', 'E']) {
        match literal.parse::<f64>() {
            Ok(value) => json_float(value),
            Err(_) => literal,
        }
    } else if literal == "-0" {
        // `json.loads("-0")` is the int 0, which has no sign.
        "0".to_owned()
    } else {
        literal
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
