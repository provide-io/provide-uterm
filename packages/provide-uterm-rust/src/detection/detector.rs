// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Cursor-aware prompt detection.

use std::sync::Arc;

use blake2::{Blake2s256, Digest};
use serde_json::{json, Map, Value};

use super::compat::{bool_default_true, py_int_or_0, py_truthy, str_or};
use super::detector_compile::{CompiledPattern, DetectorPatternCompileError};
use super::limits::MAX_SCREEN_BYTES;
use super::models::{Pattern, PromptDetectionDiagnostics, PromptMatch, Snapshot};
use super::pattern::py_regex_escape;
use crate::pycompat::strip;

/// Lines of the bottom-of-content region searched first.
pub const DEFAULT_PROMPT_REGION_TAIL_LINES: usize = 12;

/// Normalizes prompt-region text before fingerprinting.
pub type Normalizer = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Detects prompts in normalized screen text.
pub struct PromptDetector {
    pub(super) normalizer: Option<Normalizer>,
    pub(super) patterns: Vec<Pattern>,
    pub(super) strict: bool,
    pub(super) compile_failures: Vec<Map<String, Value>>,
    pub(super) compiled: Vec<CompiledPattern>,
}

/// Configures a [`PromptDetector`].
#[derive(Default)]
pub struct PromptDetectorBuilder {
    patterns: Vec<Pattern>,
    normalizer: Option<Normalizer>,
    strict: bool,
}

impl PromptDetectorBuilder {
    /// Set the fingerprint normalizer.
    #[must_use]
    pub fn normalizer(mut self, f: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        self.normalizer = Some(Arc::new(f));
        self
    }

    /// Fail on any pattern that does not compile instead of skipping it.
    #[must_use]
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Compile the patterns. Only a strict detector can fail.
    ///
    /// # Errors
    /// [`DetectorPatternCompileError`] from a strict detector.
    pub fn build(self) -> Result<PromptDetector, DetectorPatternCompileError> {
        let mut detector = PromptDetector {
            normalizer: self.normalizer,
            patterns: Vec::new(),
            strict: self.strict,
            compile_failures: Vec::new(),
            compiled: Vec::new(),
        };
        detector.swap_patterns(self.patterns)?;
        Ok(detector)
    }
}

/// The bottom-of-content region likely to hold a prompt, and whether the
/// cursor is inside it. Anchored to the last non-empty line.
pub fn prompt_region(snapshot: &Snapshot, tail_lines: usize) -> (String, bool) {
    let screen = str_or(snapshot, "screen", "");
    if screen.is_empty() {
        return (String::new(), false);
    }
    let lines: Vec<&str> = screen.split('\n').collect();
    let last = lines
        .iter()
        .rposition(|line| !strip(line).is_empty())
        .unwrap_or(0);
    let start = (last + 1).saturating_sub(tail_lines.max(1));
    let cursor_y = snapshot
        .get("cursor")
        .and_then(Value::as_object)
        .map_or(0, |c| py_int_or_0(c.get("y")));
    let inside = usize::try_from(cursor_y).is_ok_and(|y| (start..=last).contains(&y));
    let region = lines.get(start..=last).unwrap_or_default();
    (region.join("\n"), inside)
}

/// Apply `normalizer` to a non-empty region.
#[must_use]
pub fn normalize_prompt_region(region: &str, normalizer: Option<&Normalizer>) -> String {
    match normalizer {
        Some(f) if !region.is_empty() => f(region),
        _ => region.to_owned(),
    }
}

/// The negative-match regex of a pattern, `None` when it has no negative key.
pub(super) fn resolve_negative_regex(pattern: &Pattern) -> Option<String> {
    if pattern.contains_key("negative_regex") {
        return Some(str_or(pattern, "negative_regex", "").to_owned());
    }
    let nm = pattern.get("negative_match")?.as_object()?;
    let sub = str_or(nm, "pattern", "");
    Some(match str_or(nm, "match_mode", "") {
        "contains" => py_regex_escape(sub),
        "exact" => format!("^{}$", py_regex_escape(sub)),
        _ => sub.to_owned(),
    })
}

pub(super) fn match_from_pattern(pattern: &Pattern) -> PromptMatch {
    PromptMatch {
        prompt_id: str_or(pattern, "id", "").to_owned(),
        pattern: pattern.clone(),
        input_type: str_or(pattern, "input_type", "multi_key").to_owned(),
        eol_pattern: str_or(pattern, "eol_pattern", r"[\r\n]+").to_owned(),
        kv_extract: pattern.get("kv_extract").cloned().unwrap_or(Value::Null),
    }
}

/// One detection pass over `text`.
struct Scan<'a> {
    full_screen: &'a str,
    cursor_at_end: bool,
    failed: Vec<Map<String, Value>>,
    cursor_miss: Option<PromptMatch>,
}

impl Scan<'_> {
    /// First pattern surviving the negative and cursor checks wins.
    fn run<'p>(
        &mut self,
        text: &str,
        compiled: impl Iterator<Item = &'p CompiledPattern>,
        record_miss: bool,
    ) -> Option<PromptMatch> {
        for cp in compiled {
            if !cp.re.is_match(text) {
                continue;
            }
            let id = str_or(&cp.pattern, "id", "unknown");
            // negative_match is intentionally case-insensitive; positive
            // patterns are case-sensitive by design.
            if let Some((negative, source)) = &cp.negative {
                if negative.is_match(self.full_screen) {
                    self.fail(json!({
                        "pattern_id": id,
                        "reason": "negative_match",
                        "negative_pattern": source,
                    }));
                    continue;
                }
            }
            if cp.expect_cursor_at_end() && !self.cursor_at_end {
                self.fail(json!({
                    "pattern_id": id,
                    "reason": "cursor_position",
                    "expected_cursor_at_end": true,
                    "actual_cursor_at_end": self.cursor_at_end,
                }));
                if record_miss && self.cursor_miss.is_none() {
                    self.cursor_miss = Some(match_from_pattern(&cp.pattern));
                }
                continue;
            }
            return Some(match_from_pattern(&cp.pattern));
        }
        None
    }

    fn fail(&mut self, entry: Value) {
        if let Value::Object(map) = entry {
            self.failed.push(map);
        }
    }
}

impl PromptDetector {
    /// A non-strict detector: bad patterns are skipped and recorded.
    #[must_use]
    pub fn new(patterns: Vec<Pattern>) -> Self {
        let mut detector = Self {
            normalizer: None,
            patterns,
            strict: false,
            compile_failures: Vec::new(),
            compiled: Vec::new(),
        };
        detector.recompile();
        detector
    }

    /// Configure a detector over `patterns`.
    #[must_use]
    pub fn builder(patterns: Vec<Pattern>) -> PromptDetectorBuilder {
        PromptDetectorBuilder {
            patterns,
            ..PromptDetectorBuilder::default()
        }
    }

    /// Number of patterns held, compilable or not.
    #[must_use]
    pub fn pattern_count(&self) -> usize {
        self.patterns.len()
    }

    /// Recorded compile failures: `id`, optionally `regex`, and `error`.
    #[must_use]
    pub fn compile_failures(&self) -> &[Map<String, Value>] {
        &self.compile_failures
    }

    /// Stable fingerprint for detection caching (blake2s, as the reference).
    pub fn prompt_fingerprint(&self, snapshot: &Snapshot) -> String {
        // An oversized screen is never matched, so it need not be normalized.
        let oversized = str_or(snapshot, "screen", "").len() > MAX_SCREEN_BYTES;
        let region = if oversized {
            String::new()
        } else {
            prompt_region(snapshot, DEFAULT_PROMPT_REGION_TAIL_LINES).0
        };
        let normalized = normalize_prompt_region(&region, self.normalizer.as_ref());
        let digest = hex::encode(Blake2s256::digest(normalized.as_bytes()));
        let cursor_at_end = u8::from(bool_default_true(snapshot, "cursor_at_end"));
        let trailing = u8::from(py_truthy(snapshot.get("has_trailing_space")));
        let cursor = snapshot.get("cursor").and_then(Value::as_object);
        let coord = |k| cursor.map_or(0, |c| py_int_or_0(c.get(k)));
        format!(
            "{digest}:{cursor_at_end}:{trailing}:{}:{}",
            coord("x"),
            coord("y")
        )
    }

    /// Detect a prompt and report excluded candidates.
    #[must_use]
    pub fn detect_prompt_with_diagnostics(
        &self,
        snapshot: &Snapshot,
    ) -> PromptDetectionDiagnostics {
        let screen = str_or(snapshot, "screen", "");
        if screen.len() > MAX_SCREEN_BYTES {
            let mut entry = Map::new();
            entry.insert("reason".into(), "screen_too_large".into());
            return PromptDetectionDiagnostics {
                match_: None,
                regex_matched_but_failed: vec![entry],
            };
        }
        let cursor_at_end = bool_default_true(snapshot, "cursor_at_end");
        let mut scan = Scan {
            full_screen: screen,
            cursor_at_end,
            failed: Vec::new(),
            cursor_miss: None,
        };

        // Prompt region first; full screen only when the cursor is outside it.
        let (region, cursor_in_region) = prompt_region(snapshot, DEFAULT_PROMPT_REGION_TAIL_LINES);
        let mut found = None;
        if !region.is_empty() {
            let fast = self
                .compiled
                .iter()
                .filter(|cp| cursor_at_end || !cp.expect_cursor_at_end());
            found = scan.run(&region, fast, false);
        }
        if found.is_none() && !cursor_in_region {
            found = scan.run(screen, self.compiled.iter(), true);
        }
        // Matched the regex but the cursor heuristic disagreed: trailing space
        // strongly correlates with an active field.
        if found.is_none() && py_truthy(snapshot.get("has_trailing_space")) {
            found = scan.cursor_miss.take();
        }
        PromptDetectionDiagnostics {
            match_: found,
            regex_matched_but_failed: scan.failed,
        }
    }

    /// The prompt awaiting input, if any.
    #[must_use]
    pub fn detect_prompt(&self, snapshot: &Snapshot) -> Option<PromptMatch> {
        self.detect_prompt_with_diagnostics(snapshot).match_
    }

    /// Append a pattern and recompile.
    ///
    /// # Errors
    /// A strict detector keeps its old set and reports the failures.
    pub fn add_pattern(&mut self, pattern: Pattern) -> Result<(), DetectorPatternCompileError> {
        let mut patterns = self.patterns.clone();
        patterns.push(pattern);
        self.swap_patterns(patterns)
    }

    /// Replace all patterns and recompile.
    ///
    /// # Errors
    /// A strict detector keeps its old set and reports the failures.
    pub fn reload_patterns(
        &mut self,
        patterns: Vec<Pattern>,
    ) -> Result<(), DetectorPatternCompileError> {
        self.swap_patterns(patterns)
    }
}
