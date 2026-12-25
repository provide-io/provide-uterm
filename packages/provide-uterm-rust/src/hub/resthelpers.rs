// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Prompt guards on snapshots (Go `hub/resthelpers.go`).

use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::errors::{PromptRegexError, PromptRegexErrorKind};
use super::eventbus::{py_text, Event};
use super::patternsafety::{validate_pattern_safety, REGEX_SIZE_LIMIT};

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

/// Compiles a prompt guard, case-insensitive and multi-line. An absent or empty
/// one guards nothing.
///
/// # Errors
/// [`PromptRegexError`] when it is too long, has a shape that would backtrack
/// catastrophically in the reference, or does not compile.
pub fn compile_expect_regex(pattern: Option<&str>) -> Result<Option<Regex>, PromptRegexError> {
    let Some(pattern) = pattern.filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let refuse = |message: String, kind| PromptRegexError { message, kind };
    if pattern.chars().count() > MAX_EXPECT_REGEX_LEN {
        return Err(refuse(
            "expect_regex too long".to_owned(),
            PromptRegexErrorKind::TooLong,
        ));
    }
    validate_pattern_safety(pattern).map_err(|e| {
        refuse(
            format!("unsafe expect_regex: {e}"),
            PromptRegexErrorKind::Unsafe,
        )
    })?;
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .multi_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map(Some)
        .map_err(|e| {
            refuse(
                format!("invalid expect_regex: {e}"),
                PromptRegexErrorKind::Invalid,
            )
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
        Some(Value::String(screen)) => regex.is_match(screen),
        other => regex.is_match(&py_text(other)),
    })
}
