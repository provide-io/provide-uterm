// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The guard around patterns a model supplies.
//!
//! Port of `provide.uterm.ai.patterns` and `_compile_user_pattern`. The
//! structural denylist protects the servers a pattern is forwarded to, which
//! may match it with a backtracking engine. Matching here is bounded anyway:
//! linear-time where the pattern allows it, else with a backtracking budget.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use thiserror::Error;

use super::validators::rejection;
use crate::detection::{compile_py_regex, translate_py_regex};

/// Longest pattern accepted, in characters: the server refuses a longer one.
pub const MAX_USER_PATTERN_LEN: usize = 200;
/// Backtracking steps one match may take.
const BACKTRACK_LIMIT: usize = 100_000;
/// Compiled size of a backtracking pattern's linear-time parts.
const COMPILED_SIZE_LIMIT: usize = 1 << 20;

/// Why a pattern was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PatternError {
    /// Longer than [`MAX_USER_PATTERN_LEN`].
    #[error("pattern too long (max {MAX_USER_PATTERN_LEN} chars)")]
    TooLong,
    /// A shape known to backtrack exponentially.
    #[error(
        "pattern rejected: catastrophic-backtracking construct \
         (nested quantifier or quantified backreference)"
    )]
    Catastrophic,
    /// Not a pattern. The text is the engine's, so it differs from Python's.
    #[error("invalid pattern: {0}")]
    Invalid(String),
}

/// A compiled pattern whose matching time is bounded.
#[derive(Debug)]
pub struct UserPattern(Engine);

#[derive(Debug)]
enum Engine {
    Linear(Regex),
    Backtracking(Box<fancy_regex::Regex>),
}

impl UserPattern {
    /// Compiles `pattern`, a Python regular expression.
    ///
    /// # Errors
    ///
    /// [`PatternError`] when it is too long, dangerous or malformed.
    pub fn compile(pattern: &str) -> Result<Self, PatternError> {
        if pattern.chars().nth(MAX_USER_PATTERN_LEN).is_some() {
            return Err(PatternError::TooLong);
        }
        if has_catastrophic_construct(pattern) {
            return Err(PatternError::Catastrophic);
        }
        let error = match compile_py_regex(pattern, "") {
            Ok(regex) => return Ok(Self(Engine::Linear(regex))),
            Err(error) => error.source.to_string(),
        };
        // Look-around and back-references need the backtracking engine.
        fancy_regex::RegexBuilder::new(&translate_py_regex(pattern))
            .backtrack_limit(BACKTRACK_LIMIT)
            .delegate_size_limit(COMPILED_SIZE_LIMIT)
            .delegate_dfa_size_limit(COMPILED_SIZE_LIMIT)
            .build()
            .map(|regex| Self(Engine::Backtracking(Box::new(regex))))
            .map_err(|_| {
                // The engine draws the pattern; its last line says what is wrong.
                let line = error.lines().last().unwrap_or_default();
                PatternError::Invalid(line.trim_start_matches("error: ").to_owned())
            })
    }

    /// Reports whether the pattern is found in `text`. Running out of the
    /// backtracking budget is not a match.
    #[must_use]
    pub fn is_match(&self, text: &str) -> bool {
        match &self.0 {
            Engine::Linear(regex) => regex.is_match(text),
            Engine::Backtracking(regex) => regex.is_match(text).unwrap_or(false),
        }
    }
}

/// Compiles the pattern a tool was given, if any.
pub(super) fn compile_optional(
    pattern: Option<&str>,
) -> Result<Option<UserPattern>, Map<String, Value>> {
    pattern
        .map(UserPattern::compile)
        .transpose()
        .map_err(|error| rejection("invalid_pattern", "detail", error.to_string()))
}

#[allow(clippy::expect_used)] // Reason: a literal pattern, compiled by the tests.
static QUANTIFIED_BACKREF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[1-9][0-9]?[+*{]").expect("built-in pattern compiles"));

/// Reports whether `pattern` holds a nested quantifier such as `(a+)+` or a
/// quantified backreference such as `\1+`.
///
/// A denylist of the usual shapes, not a proof of anything else.
#[must_use]
pub fn has_catastrophic_construct(pattern: &str) -> bool {
    QUANTIFIED_BACKREF.is_match(pattern) || has_nested_quantifier(pattern)
}

fn has_nested_quantifier(pattern: &str) -> bool {
    let mut open = Vec::new();
    let mut chars = pattern.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            // An escaped parenthesis is a literal.
            '\\' => {
                chars.next();
            }
            '(' => open.push(at + 1),
            ')' => {
                // An unopened `)` is left to the compiler to refuse.
                let Some(body) = open.pop().and_then(|start| pattern.get(start..at)) else {
                    continue;
                };
                let quantified = matches!(chars.peek(), Some((_, '+' | '*' | '{')));
                if quantified && is_repeated_unit(body) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Reports whether a group's body ends in a quantifier or is a backreference.
fn is_repeated_unit(body: &str) -> bool {
    if is_backreference(body) {
        return true;
    }
    let mut last = body.chars().rev();
    match (last.next(), last.next()) {
        // A lazy quantifier: the real one comes before the `?`.
        (Some('?'), Some('+' | '*' | '}')) => true,
        (Some('+' | '*' | '}'), before) => before != Some('\\'),
        _ => false,
    }
}

/// `\1` to `\99`, and nothing else.
fn is_backreference(body: &str) -> bool {
    body.strip_prefix('\\').is_some_and(|digits| {
        matches!(digits.len(), 1 | 2)
            && !digits.starts_with('0')
            && digits.bytes().all(|b| b.is_ascii_digit())
    })
}
