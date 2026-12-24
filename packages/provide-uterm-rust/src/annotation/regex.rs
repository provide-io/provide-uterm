// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pattern compilation.

use regex::{Regex, RegexBuilder};

/// Largest regex source accepted.
pub const MAX_PATTERN_BYTES: usize = 16 * 1024;
/// Largest compiled regex program.
const MAX_PROGRAM_BYTES: usize = 4 * 1024 * 1024;

/// Why a pattern was refused.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RegexFault {
    /// Longer than [`MAX_PATTERN_BYTES`].
    #[error("pattern exceeds {MAX_PATTERN_BYTES} bytes")]
    TooLong,
    /// Rejected by the regex engine (syntax, unsupported construct, size).
    #[error(transparent)]
    Engine(#[from] regex::Error),
}

/// A Python-syntax regex that cannot be compiled by a linear-time engine
/// (typically look-around or back-references).
#[derive(Debug, thiserror::Error)]
#[error("regex {pattern:?} is not RE2-compatible: {source}")]
pub struct Re2TranslateError {
    /// The offending pattern, shortened when it was too long.
    pub pattern: String,
    /// The underlying fault.
    #[source]
    pub source: RegexFault,
}

/// Compile a Python-syntax regex. The pattern is passed through unchanged.
///
/// # Errors
/// [`Re2TranslateError`] when the pattern is too long or does not compile.
pub fn compile_pattern(pattern: &str) -> Result<Regex, Re2TranslateError> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(Re2TranslateError {
            pattern: pattern.chars().take(64).collect(),
            source: RegexFault::TooLong,
        });
    }
    RegexBuilder::new(pattern)
        .size_limit(MAX_PROGRAM_BYTES)
        .build()
        .map_err(|e| Re2TranslateError {
            pattern: pattern.to_owned(),
            source: e.into(),
        })
}

/// Compile a known-good built-in pattern.
// Only constant patterns reach this, and the tests compile every one of them.
#[allow(clippy::panic)]
pub(super) fn must_compile(pattern: &str) -> Regex {
    match compile_pattern(pattern) {
        Ok(re) => re,
        Err(e) => panic!("{e}"),
    }
}
