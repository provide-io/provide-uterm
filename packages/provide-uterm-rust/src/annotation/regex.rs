// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pattern compilation.

use regex::Regex;

/// A Python-syntax regex that cannot be compiled by a linear-time engine
/// (typically look-around or back-references).
#[derive(Debug, thiserror::Error)]
#[error("regex {pattern:?} is not RE2-compatible: {source}")]
pub struct Re2TranslateError {
    /// The offending pattern.
    pub pattern: String,
    /// The underlying compile error.
    #[source]
    pub source: regex::Error,
}

/// Compile a Python-syntax regex. The pattern is passed through unchanged.
pub fn compile_pattern(pattern: &str) -> Result<Regex, Re2TranslateError> {
    Regex::new(pattern).map_err(|source| Re2TranslateError {
        pattern: pattern.to_owned(),
        source,
    })
}

/// Compile a known-good built-in pattern; panics on a programming error.
pub(super) fn must_compile(pattern: &str) -> Regex {
    match compile_pattern(pattern) {
        Ok(re) => re,
        Err(e) => panic!("{e}"),
    }
}
