// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The OpenSSH `authorized_keys` resolver.

use std::path::PathBuf;

use async_trait::async_trait;
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;
use tokio::io::AsyncReadExt;

use super::{
    fingerprint_from_openssh_blob, AuthError, ResolvedIdentity, SshKeyResolver, KEY_PREFIXES,
    MAX_KEYS_FILE_BYTES, MAX_KEY_BYTES,
};

/// Resolves identities against a file in `authorized_keys` format. Recognised
/// options: `subject="..."` (defaults to the comment, then `key:<fp>`) and
/// `claim-<name>="..."`; other options are kept in claims under `_options`.
///
/// The file is read on each resolve, so key rotation takes effect immediately.
#[derive(Debug, Clone)]
pub struct AuthorizedKeysFileResolver {
    path: PathBuf,
}

impl AuthorizedKeysFileResolver {
    /// A resolver over `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Parse the file, skipping malformed lines: one bad entry should not lock
    /// everybody out. A missing file yields no entries.
    async fn load_entries(&self) -> Result<Vec<AuthorizedKeyEntry>, AuthError> {
        let file = match tokio::fs::File::open(&self.path).await {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut text = String::new();
        file.take(MAX_KEYS_FILE_BYTES + 1)
            .read_to_string(&mut text)
            .await?;
        if text.len() as u64 > MAX_KEYS_FILE_BYTES {
            return Err(AuthError::TooLarge);
        }
        let line_break = |c| {
            matches!(
                c,
                '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'
                    ..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
        };
        Ok(text
            .split(line_break)
            .map(|line| line.trim_matches(is_space))
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| parse_authorized_keys_line(line).ok())
            .collect())
    }
}

#[async_trait]
impl SshKeyResolver for AuthorizedKeysFileResolver {
    async fn resolve(
        &self,
        fingerprint: &str,
        _pubkey_blob: &[u8],
        _username: &str,
    ) -> Result<Option<ResolvedIdentity>, AuthError> {
        Ok(self
            .load_entries()
            .await?
            .into_iter()
            .find(|entry| bool::from(entry.fingerprint.as_bytes().ct_eq(fingerprint.as_bytes())))
            .map(|entry| ResolvedIdentity {
                subject: entry.subject,
                claims: entry.claims,
                fingerprint: entry.fingerprint,
            }))
    }
}

/// One parsed `authorized_keys` line.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthorizedKeyEntry {
    /// The key's `SHA256:` fingerprint.
    pub fingerprint: String,
    /// The identity the key resolves to.
    pub subject: String,
    /// Claims from the options field.
    pub claims: Map<String, Value>,
}

/// Python's `str.isspace`.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Split off the first whitespace-delimited word, returning it and the rest
/// with its leading whitespace removed.
fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches(is_space);
    let end = text.find(is_space).unwrap_or(text.len());
    let (word, rest) = text.split_at_checked(end).unwrap_or((text, ""));
    (word, rest.trim_start_matches(is_space))
}

/// Parse one non-empty, non-comment line:
/// `[options] keytype base64-payload [comment...]`.
///
/// # Errors
/// [`AuthError`] when the key type and payload are missing or unreadable.
pub fn parse_authorized_keys_line(line: &str) -> Result<AuthorizedKeyEntry, AuthError> {
    if line.len() > MAX_KEY_BYTES {
        return Err(AuthError::TooLarge);
    }
    let end = find_first_token_end(line);
    let (first, tail) = line.split_at_checked(end).unwrap_or((line, ""));
    let (options, rest) = if KEY_PREFIXES.iter().any(|p| first.starts_with(p)) {
        ("", line)
    } else {
        (first, tail.trim_start_matches(is_space))
    };
    let (keytype, rest) = split_word(rest);
    let (payload, comment) = split_word(rest);
    if keytype.is_empty() || payload.is_empty() {
        return Err(AuthError::MissingPayload);
    }
    let blob = format!("{keytype} {payload}");
    if !blob.is_ascii() {
        return Err(AuthError::MalformedKey);
    }
    let fingerprint = fingerprint_from_openssh_blob(blob.as_bytes())?;

    let mut options = parse_options(options);
    let subject = match options.shift_remove("subject") {
        Some(Value::String(s)) if !s.is_empty() => s,
        _ => match comment.trim_matches(is_space) {
            "" => format!("key:{fingerprint}"),
            comment => comment.to_owned(),
        },
    };
    let mut claims = Map::new();
    let mut leftover = Map::new();
    for (key, value) in options {
        match key.strip_prefix("claim-") {
            Some(name) => claims.insert(name.to_owned(), value),
            None => leftover.insert(key, value),
        };
    }
    if !leftover.is_empty() {
        claims.insert("_options".to_owned(), Value::Object(leftover));
    }
    Ok(AuthorizedKeyEntry {
        fingerprint,
        subject,
        claims,
    })
}

/// Index of the first whitespace outside double quotes, so
/// `command="echo hi",no-pty` is one token. Backslashes are not interpreted.
pub(super) fn find_first_token_end(line: &str) -> usize {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if is_space(c) && !quoted {
            return i;
        }
    }
    line.len()
}

/// `key="value"` becomes a string, a bare flag `true`.
pub(super) fn parse_options(options: &str) -> Map<String, Value> {
    split_options(options)
        .into_iter()
        .map(|token| match token.split_once('=') {
            Some((key, value)) => (
                key.trim_matches(is_space).to_owned(),
                Value::from(value.trim_matches(is_space).trim_matches('"')),
            ),
            None => (token.trim_matches(is_space).to_owned(), Value::Bool(true)),
        })
        .collect()
}

/// Split on the commas outside quotes, dropping empty tokens.
pub(super) fn split_options(options: &str) -> Vec<&str> {
    let mut quoted = false;
    options
        .split(|c| {
            quoted ^= c == '"';
            c == ',' && !quoted
        })
        .filter(|token| !token.is_empty())
        .collect()
}
