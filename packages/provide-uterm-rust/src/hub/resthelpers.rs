// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Prompt guards on snapshots (Go `hub/resthelpers.go`).

use regex::Regex;
use serde_json::Value;

use super::errors::{PromptRegexError, PromptRegexErrorKind};
use super::eventbus::{py_text, Event};
use crate::patterns::{compile, is_at_the_end_of, Flags, PatternError};

/// Longest prompt guard regex, in characters.
pub const MAX_EXPECT_REGEX_LEN: usize = 200;

/// The id of the prompt detected in a snapshot.
#[must_use]
pub fn extract_prompt_id(snapshot: Option<&Event>) -> Option<&str> {
    snapshot?
        .get("prompt_detected")?
        .get("prompt_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// Compiles what a guarded send waits for on the screen. An absent or empty
/// pattern guards nothing.
///
/// # Errors
/// [`PromptRegexError`] when it is too long, may take too long, or is not in
/// order.
pub fn compile_expect_regex(
    pattern: Option<&str>,
    flags: Flags,
) -> Result<Option<Regex>, PromptRegexError> {
    let Some(pattern) = pattern.filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let compiled = compile(pattern, MAX_EXPECT_REGEX_LEN, flags);
    compiled.map(Some).map_err(|error| {
        use PromptRegexErrorKind::{Invalid, TooLong, Unsafe};
        let (kind, message) = match &error {
            PatternError::TooLong(_) => (TooLong, "expect_regex too long".to_owned()),
            PatternError::Costly => (Unsafe, format!("unsafe expect_regex: {error}")),
            // What is wrong with it, and where.
            PatternError::Invalid(why) => (Invalid, format!("invalid expect_regex: {why}")),
            PatternError::TwoKinds => (Invalid, format!("invalid expect_regex: {error}")),
        };
        PromptRegexError { message, kind }
    })
}

/// Whether a snapshot shows the expected prompt and matches the expected regex.
#[must_use]
pub fn snapshot_matches(
    snapshot: Option<&Event>,
    expect_prompt_id: Option<&str>,
    expect_regex: Option<&Regex>,
) -> bool {
    let Some(snapshot) = snapshot else {
        return false;
    };
    let expected_id = expect_prompt_id.filter(|id| !id.is_empty());
    if expected_id.is_some() && extract_prompt_id(Some(snapshot)) != expected_id {
        return false;
    }
    expect_regex.is_none_or(|regex| match snapshot.get("screen") {
        Some(Value::String(screen)) => is_at_the_end_of(regex, screen),
        other => is_at_the_end_of(regex, &py_text(other)),
    })
}
