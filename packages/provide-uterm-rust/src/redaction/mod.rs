// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Redaction helpers for terminal logs and captures. Port of
//! `provide.uterm.redaction` (Go package `redaction`), plus the rule-driven
//! [`StreamRedactor`] and its [`default_rules`] from
//! `provide.uterm.server.bridge.hub` (which the Go port keeps in `hub`).
//!
//! Patterns are read with `CPython` `re` semantics; see [`PyPattern`].

mod defaults;
mod pattern;
mod stream;
mod structure;

use thiserror::Error;

pub use defaults::{default_rules, redact_credentials};
pub use pattern::PyPattern;
pub use stream::{RedactionRule, StreamRedactor, DEFAULT_REPLACEMENT};
pub use structure::{
    is_sensitive_key, key_segments, redact_structure, StructureOptions, DEPTH_LIMIT_MARKER,
    MAX_CONFIGURABLE_DEPTH, REDACT_MAX_DEPTH, SENSITIVE_KEY_MARKER,
};

/// Longest pattern accepted.
pub const MAX_PATTERN_BYTES: usize = 4096;

/// Most rules (or patterns) one redactor may hold.
pub const MAX_RULES: usize = 256;

/// A redaction failure.
#[derive(Debug, Error)]
pub enum RedactionError {
    /// A pattern did not compile (Python raises `re.error`).
    #[error("invalid redaction pattern: {0}")]
    Pattern(#[from] Box<fancy_regex::Error>),
    /// A pattern over [`MAX_PATTERN_BYTES`].
    #[error("redaction pattern is too long")]
    PatternTooLong,
    /// More than [`MAX_RULES`] rules.
    #[error("too many redaction rules")]
    TooManyRules,
}

/// Rewrites text, replacing sensitive spans.
pub type Redactor = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Build a text redactor from regex patterns, applied one after another. With
/// no patterns the redactor is the identity function.
///
/// # Errors
/// [`RedactionError`] when a pattern does not compile or a limit is exceeded.
pub fn make_redactor<S: AsRef<str>>(patterns: &[S]) -> Result<Redactor, RedactionError> {
    if patterns.len() > MAX_RULES {
        return Err(RedactionError::TooManyRules);
    }
    let compiled = patterns
        .iter()
        .map(|p| PyPattern::new(p.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Box::new(move |text| {
        compiled.iter().fold(text.to_owned(), |result, pattern| {
            pattern.replace_all(&result, DEFAULT_REPLACEMENT)
        })
    }))
}

/// Apply `redactor` to `text`, preserving it when none is configured.
#[must_use]
pub fn redact_text(text: &str, redactor: Option<&Redactor>) -> String {
    match redactor {
        Some(redact) => redact(text),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests;
