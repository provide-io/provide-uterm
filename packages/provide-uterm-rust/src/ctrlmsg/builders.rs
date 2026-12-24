// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Typed builders for control messages.

use std::fmt;

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

use super::{CtrlMsgError, Payload, VALID_LINK_ACTIONS};
use crate::pycompat::{dumps_map, str_repr, DumpsOptions};

/// Protocol version stamped into every identity message.
const IDENTITY_VERSION: i64 = 1;

/// Optional arguments of [`make_identity`].
#[derive(Clone, PartialEq)]
pub struct IdentityOptions {
    /// Additional claims. `Some` — even when empty — puts a `claims` key in
    /// the message.
    pub claims: Option<Payload>,
    /// SSH key fingerprint.
    pub fingerprint: String,
    /// Transport name (default `"ssh"`).
    pub transport: String,
    /// HMAC key. Empty leaves the message unsigned.
    pub secret: Vec<u8>,
}

impl Default for IdentityOptions {
    fn default() -> Self {
        Self {
            claims: None,
            fingerprint: String::new(),
            transport: "ssh".to_owned(),
            secret: Vec::new(),
        }
    }
}

/// Shows whether a secret is set, never its value.
impl fmt::Debug for IdentityOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret = if self.secret.is_empty() {
            "<none>"
        } else {
            "<redacted>"
        };
        f.debug_struct("IdentityOptions")
            .field("claims", &self.claims)
            .field("fingerprint", &self.fingerprint)
            .field("transport", &self.transport)
            .field("secret", &format_args!("{secret}"))
            .finish()
    }
}

fn message(kind: &str) -> Payload {
    let mut msg = Payload::new();
    msg.insert("type".to_owned(), kind.into());
    msg
}

fn non_empty(builder: &'static str, field: &'static str, value: &str) -> Result<(), CtrlMsgError> {
    if value.is_empty() {
        return Err(CtrlMsgError::Empty { builder, field });
    }
    Ok(())
}

/// Builds an `identity` message.
///
/// With a non-empty secret the message carries `signature`: the lowercase hex
/// HMAC-SHA256 of `{version}:{subject}:{fingerprint}:{transport}:{claims}`,
/// where `claims` is the canonical JSON of the claims (`{}` when absent).
///
/// # Errors
///
/// When `subject` is empty.
pub fn make_identity(subject: &str, options: IdentityOptions) -> Result<Payload, CtrlMsgError> {
    non_empty("make_identity", "subject", subject)?;
    let IdentityOptions {
        claims,
        fingerprint,
        transport,
        secret,
    } = options;

    let signature = if secret.is_empty() {
        None
    } else {
        let claims_json = claims.as_ref().map_or_else(
            || "{}".to_owned(),
            |c| dumps_map(c, &DumpsOptions::CANONICAL),
        );
        let signed =
            format!("{IDENTITY_VERSION}:{subject}:{fingerprint}:{transport}:{claims_json}");
        Some(hmac_sha256_hex(&secret, signed.as_bytes())?)
    };

    let mut msg = message("identity");
    msg.insert("version".to_owned(), IDENTITY_VERSION.into());
    msg.insert("subject".to_owned(), subject.into());
    msg.insert("fingerprint".to_owned(), fingerprint.into());
    msg.insert("transport".to_owned(), transport.into());
    if let Some(claims) = claims {
        msg.insert("claims".to_owned(), claims.into());
    }
    if let Some(signature) = signature {
        msg.insert("signature".to_owned(), signature.into());
    }
    Ok(msg)
}

fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> Result<String, CtrlMsgError> {
    // HMAC takes a key of any length, so this error is not reachable in
    // practice; the trait also covers fixed-length MACs.
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|err| CtrlMsgError::Signing(err.to_string()))?;
    mac.update(data);
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn token_message(
    builder: &'static str,
    kind: &str,
    token: &str,
    player_id: Option<i64>,
) -> Result<Payload, CtrlMsgError> {
    non_empty(builder, "token", token)?;
    let mut msg = message(kind);
    msg.insert("token".to_owned(), token.into());
    if let Some(id) = player_id {
        msg.insert("player_id".to_owned(), id.into());
    }
    Ok(msg)
}

/// Builds a `session_token` message.
///
/// # Errors
///
/// When `token` is empty.
pub fn make_session_token(token: &str, player_id: Option<i64>) -> Result<Payload, CtrlMsgError> {
    token_message("make_session_token", "session_token", token, player_id)
}

/// Builds a `resume` message.
///
/// # Errors
///
/// When `token` is empty.
pub fn make_resume(token: &str, player_id: Option<i64>) -> Result<Payload, CtrlMsgError> {
    token_message("make_resume", "resume", token, player_id)
}

/// Builds a `resume_ok` message.
#[must_use]
pub fn make_resume_ok() -> Payload {
    message("resume_ok")
}

/// Builds a `resume_failed` message. An empty reason is still included.
#[must_use]
pub fn make_resume_failed(reason: Option<&str>) -> Payload {
    let mut msg = message("resume_failed");
    if let Some(reason) = reason {
        msg.insert("reason".to_owned(), reason.into());
    }
    msg
}

/// Every field a link-pattern entry may carry, in wire order.
const LINK_PATTERN_FIELDS: [&str; 9] = [
    "pattern",
    "action",
    "id",
    "flags",
    "group",
    "payload",
    "hover",
    "line_contains",
    "class",
];

/// Builds a `link_patterns` message, validating each entry.
///
/// `pattern` (string) and `action` (`cmd`/`url`/`key`/`focus`) are required;
/// `group` is an integer or string, `payload` is anything, and the remaining
/// optional fields are strings. A null optional is dropped, as Pydantic's
/// `exclude_none` does. An unknown or mistyped field is an error.
///
/// # Errors
///
/// At the first entry that fails validation.
pub fn make_link_patterns(patterns: &[Payload]) -> Result<Payload, CtrlMsgError> {
    let entries = patterns
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            validate_entry(entry)
                .map(Value::Object)
                .map_err(|reason| CtrlMsgError::InvalidEntry { index, reason })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut msg = message("link_patterns");
    msg.insert("patterns".to_owned(), entries.into());
    Ok(msg)
}

fn validate_entry(entry: &Payload) -> Result<Payload, String> {
    // The alphabetically first unknown field, so the message is stable.
    if let Some(unknown) = entry
        .keys()
        .filter(|k| !LINK_PATTERN_FIELDS.contains(&k.as_str()))
        .min()
    {
        return Err(format!("unknown field {}", str_repr(unknown)));
    }
    let mut out = Payload::new();
    for field in LINK_PATTERN_FIELDS {
        let required = matches!(field, "pattern" | "action");
        let value = match entry.get(field) {
            None if required => return Err(format!("field '{field}' is required")),
            None => continue,
            Some(Value::Null) if !required => continue,
            Some(value) => value,
        };
        if let Some(problem) = field_problem(field, value) {
            return Err(format!("field '{field}' {problem}"));
        }
        out.insert(field.to_owned(), value.clone());
    }
    Ok(out)
}

fn field_problem(field: &str, value: &Value) -> Option<String> {
    match (field, value) {
        ("group", Value::Number(n)) if !n.to_string().contains(['.', 'e', 'E']) => None,
        ("group", other) if !other.is_string() => Some("must be an int or string".to_owned()),
        ("action", Value::String(s)) if !VALID_LINK_ACTIONS.contains(&s.as_str()) => Some(format!(
            "is invalid ({}); must be one of [{}]",
            str_repr(s),
            VALID_LINK_ACTIONS.join(" ")
        )),
        ("payload", _) | (_, Value::String(_)) => None,
        _ => Some("must be a string".to_owned()),
    }
}

/// Builds a `presence_update` message with arbitrary extra fields. Null
/// fields are dropped; a field named `type` or `user_id` overrides.
#[must_use]
pub fn make_presence_update(user_id: &str, fields: &Payload) -> Payload {
    let mut msg = message("presence_update");
    msg.insert("user_id".to_owned(), user_id.into());
    for (key, value) in fields.iter().filter(|(_, v)| !v.is_null()) {
        msg.insert(key.clone(), value.clone());
    }
    msg
}
