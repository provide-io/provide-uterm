// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Makes a decoded response body safe to log.

use serde_json::Value;

/// Characters of a string kept in log output.
const MAX_STRING_CHARS: usize = 500;
/// Elements of a list kept in log output.
const MAX_LIST_ITEMS: usize = 10;
/// Case-insensitive substrings marking a key whose value is redacted.
const SENSITIVE_KEY_PARTS: [&str; 6] = ["token", "secret", "password", "key", "auth", "session_id"];

/// Replaces values under sensitive keys and shortens long strings and lists.
pub(super) fn sanitize(value: &Value) -> Value {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                let value = if is_sensitive(key) {
                    "***".into()
                } else {
                    sanitize(value)
                };
                (key.clone(), value)
            })
            .collect(),
        Value::Array(items) => {
            let elided = (items.len() > MAX_LIST_ITEMS).then(|| "...".into());
            items
                .iter()
                .take(MAX_LIST_ITEMS)
                .map(sanitize)
                .chain(elided)
                .collect()
        }
        Value::String(text) => match text.char_indices().nth(MAX_STRING_CHARS) {
            Some((at, _)) => format!("{}...", text.get(..at).unwrap_or_default()).into(),
            None => value.clone(),
        },
        _ => value.clone(),
    }
}

fn is_sensitive(key: &str) -> bool {
    let key = key.to_lowercase();
    SENSITIVE_KEY_PARTS.iter().any(|part| key.contains(part))
}
