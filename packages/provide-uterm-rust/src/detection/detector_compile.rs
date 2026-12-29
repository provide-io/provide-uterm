// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pattern compilation for [`PromptDetector`].

use regex::Regex;
use serde_json::{Map, Value};

use super::compat::{bool_default_true, str_or};
use super::detector::{resolve_negative_regex, PromptDetector};
use super::limits::MAX_PATTERNS;
use super::models::Pattern;
use super::pattern::compile_py_regex;

/// A strict detector was given patterns that do not compile.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct DetectorPatternCompileError {
    /// One entry per failed pattern.
    pub failures: Vec<Map<String, Value>>,
    message: String,
}

impl DetectorPatternCompileError {
    fn new(failures: Vec<Map<String, Value>>) -> Self {
        let parts: Vec<String> = failures
            .iter()
            .map(|f| format!("{}: {}", str_or(f, "id", ""), str_or(f, "error", "")))
            .collect();
        let message = format!(
            "{} pattern(s) failed to compile in strict mode: {}",
            failures.len(),
            parts.join(", ")
        );
        Self { failures, message }
    }
}

/// A compiled positive regex, its source pattern and optional negative regex.
pub(super) struct CompiledPattern {
    pub(super) re: Regex,
    pub(super) pattern: Pattern,
    pub(super) negative: Option<(Regex, String)>,
}

impl CompiledPattern {
    pub(super) fn expect_cursor_at_end(&self) -> bool {
        bool_default_true(&self.pattern, "expect_cursor_at_end")
    }
}

fn failure(id: &str, regex: Option<&str>, error: String) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("id".into(), id.into());
    if let Some(regex) = regex {
        entry.insert("regex".into(), regex.into());
    }
    entry.insert("error".into(), error.into());
    entry
}

/// Positive regexes compile MULTILINE, negative ones MULTILINE|IGNORECASE. An
/// uncompilable negative regex is treated as absent.
fn compile(patterns: &[Pattern]) -> (Vec<CompiledPattern>, Vec<Map<String, Value>>) {
    let mut compiled = Vec::new();
    let mut failed = Vec::new();
    if patterns.len() > MAX_PATTERNS {
        let error = format!("more than {MAX_PATTERNS} patterns; the rest are ignored");
        failed.push(failure("unknown", None, error));
    }
    for pattern in patterns.iter().take(MAX_PATTERNS) {
        let id = str_or(pattern, "id", "unknown");
        let Some(source) = pattern.get("regex") else {
            failed.push(failure(id, None, "Missing key: 'regex'".into()));
            continue;
        };
        // The reference does not survive one that is no text.
        let Some(source) = source.as_str() else {
            let source = source.to_string();
            failed.push(failure(id, Some(&source), "not a text".into()));
            continue;
        };
        match compile_py_regex(source, "m") {
            Ok(re) => compiled.push(CompiledPattern {
                re,
                pattern: pattern.clone(),
                negative: resolve_negative_regex(pattern)
                    .filter(|n| !n.is_empty())
                    .and_then(|n| compile_py_regex(&n, "mi").ok().map(|re| (re, n))),
            }),
            Err(e) => failed.push(failure(id, Some(source), e.to_string())),
        }
    }
    (compiled, failed)
}

impl PromptDetector {
    /// Compile the current patterns, never failing.
    pub(super) fn recompile(&mut self) {
        let (compiled, failed) = compile(&self.patterns);
        self.compiled = compiled;
        if !failed.is_empty() {
            self.compile_failures = failed;
        }
    }

    /// Replace the patterns; a strict failure leaves the old set active.
    pub(super) fn swap_patterns(
        &mut self,
        candidate: Vec<Pattern>,
    ) -> Result<(), DetectorPatternCompileError> {
        let (compiled, failed) = compile(&candidate);
        if !failed.is_empty() {
            self.compile_failures.clone_from(&failed);
            if self.strict {
                return Err(DetectorPatternCompileError::new(failed));
            }
        }
        self.patterns = candidate;
        self.compiled = compiled;
        Ok(())
    }
}
