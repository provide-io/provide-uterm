// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Structured (JSON) redaction and the key-aware credential rule.

use serde_json::Value;

/// How many container levels [`redact_structure`] walks. Real frames are two or
/// three levels deep; the cap bounds the recursion on a hostile frame.
pub const REDACT_MAX_DEPTH: usize = 32;

/// Highest depth cap a caller may ask for; larger requests are clamped, which
/// only redacts more.
pub const MAX_CONFIGURABLE_DEPTH: usize = 128;

/// Replaces a container at or past the depth cap. The subtree goes whole: an
/// unwalked subtree is an unredacted one.
pub const DEPTH_LIMIT_MARKER: &str = "[NESTED_REDACTED]";

/// Replaces the value of a sensitive key under key-aware redaction.
pub const SENSITIVE_KEY_MARKER: &str = "[SECRET_REDACTED]";

const SENSITIVE_SEGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "credential",
    "credentials",
    "cookie",
    "authorization",
    "apikey",
];
const SENSITIVE_PAIRS: &[(&str, &str)] = &[("api", "key"), ("private", "key"), ("access", "key")];
const NON_SECRET_SUFFIXES: &[&str] = &[
    "count", "len", "length", "size", "type", "kind", "ttl", "expiry", "expires", "hash",
    "required", "enabled",
];

/// Split `key` into lower-case segments: camelCase is split (`accessToken`,
/// `APIKey`), and `-`, `.` and spaces separate like `_`.
pub fn key_segments(key: &str) -> Vec<String> {
    let chars: Vec<char> = key.chars().collect();
    let mut split = String::with_capacity(key.len() * 2);
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            let prev = chars[i - 1];
            let ends_acronym =
                prev.is_ascii_uppercase() && chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if prev.is_ascii_lowercase() || prev.is_ascii_digit() || ends_acronym {
                split.push('_');
            }
        }
        split.push(c);
    }
    split
        .to_lowercase()
        .split(['_', '-', '.', ' '])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether `key` names a credential field: some segment is a credential word or
/// two adjacent ones form a pair (`api_key`), unless the last segment says the
/// field only describes a credential (`token_count`).
#[must_use]
pub fn is_sensitive_key(key: &str) -> bool {
    let segments = key_segments(key);
    match segments.last() {
        None => false,
        Some(last) if NON_SECRET_SUFFIXES.contains(&last.as_str()) => false,
        Some(_) => {
            segments
                .iter()
                .any(|s| SENSITIVE_SEGMENTS.contains(&s.as_str()))
                || segments.windows(2).any(|w| {
                    SENSITIVE_PAIRS
                        .iter()
                        .any(|(a, b)| w[0] == *a && w[1] == *b)
                })
        }
    }
}

/// Options for [`redact_structure`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StructureOptions {
    /// Mask the value of every sensitive key (unless it is null).
    pub key_aware: bool,
    /// Depth cap override; `Some(0)` caps at the root. `None` selects
    /// [`REDACT_MAX_DEPTH`].
    pub max_depth: Option<usize>,
}

/// A redacted copy of a JSON value: strings go through `redact` at any depth,
/// containers at the depth cap become [`DEPTH_LIMIT_MARKER`], and everything
/// else is unchanged.
#[must_use]
pub fn redact_structure(
    value: &Value,
    redact: &dyn Fn(&str) -> String,
    options: StructureOptions,
) -> Value {
    let max_depth = options
        .max_depth
        .unwrap_or(REDACT_MAX_DEPTH)
        .min(MAX_CONFIGURABLE_DEPTH);
    walk(value, redact, options.key_aware, max_depth)
}

fn walk(value: &Value, redact: &dyn Fn(&str) -> String, key_aware: bool, left: usize) -> Value {
    match value {
        Value::String(s) => Value::String(redact(s)),
        Value::Array(_) | Value::Object(_) if left == 0 => DEPTH_LIMIT_MARKER.into(),
        Value::Array(items) => items
            .iter()
            .map(|item| walk(item, redact, key_aware, left - 1))
            .collect(),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| {
                    let item = if key_aware && !item.is_null() && is_sensitive_key(key) {
                        SENSITIVE_KEY_MARKER.into()
                    } else {
                        walk(item, redact, key_aware, left - 1)
                    };
                    (key.clone(), item)
                })
                .collect(),
        ),
        scalar => scalar.clone(),
    }
}
