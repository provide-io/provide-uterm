// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Keeps the configured credentials out of failures, logs and MCP results.
//!
//! A server may echo a request, or a terminal may show the token this process
//! was started with. Neither a log nor a model has any use for it.

use percent_encoding::percent_decode_str;
use reqwest::Url;
use serde_json::{Map, Value};

/// What a credential is replaced with.
const MASK: &str = "***";
/// Shorter values are left alone: masking them would mangle ordinary text.
const MIN_SECRET_BYTES: usize = 8;
/// Substrings of a header name whose value is a credential.
const SECRET_NAME_PARTS: [&str; 7] = [
    "auth",
    "token",
    "secret",
    "password",
    "key",
    "cookie",
    "credential",
];

/// The credentials to mask. It has no `Debug` on purpose.
pub(crate) struct Secrets(Vec<String>);

impl Secrets {
    /// Those in the headers and URL this process was configured with.
    pub(crate) fn collect(base_url: &str, headers: &[(String, String)]) -> Self {
        let mut secrets = Vec::new();
        for (name, value) in headers {
            let name = name.to_lowercase();
            if SECRET_NAME_PARTS.iter().any(|part| name.contains(part)) {
                secrets.push(value.trim().to_owned());
                // `Bearer <token>`: the token on its own as well.
                if let Some((_, credential)) = value.trim().split_once(' ') {
                    secrets.push(credential.trim().to_owned());
                }
            }
        }
        if let Some(password) = Url::parse(base_url)
            .ok()
            .and_then(|url| url.password().map(str::to_owned))
        {
            secrets.push(percent_decode_str(&password).decode_utf8_lossy().into());
            secrets.push(password);
        }
        secrets.retain(|secret| secret.len() >= MIN_SECRET_BYTES);
        // The longest first, so none leaves a piece of a longer one behind.
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.dedup();
        Self(secrets)
    }

    pub(crate) fn mask_text(&self, text: String) -> String {
        self.0.iter().fold(text, |text, secret| {
            if text.contains(secret.as_str()) {
                text.replace(secret.as_str(), MASK)
            } else {
                text
            }
        })
    }

    pub(crate) fn mask_object(&self, object: Map<String, Value>) -> Map<String, Value> {
        if self.0.is_empty() {
            return object;
        }
        object
            .into_iter()
            .map(|(key, value)| (self.mask_text(key), self.mask(value)))
            .collect()
    }

    pub(crate) fn mask(&self, value: Value) -> Value {
        match value {
            Value::String(text) => self.mask_text(text).into(),
            Value::Array(items) => items.into_iter().map(|item| self.mask(item)).collect(),
            Value::Object(object) => self.mask_object(object).into(),
            other => other,
        }
    }
}
