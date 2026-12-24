// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stateless hot-path pattern detector.

use std::borrow::Cow;
use std::collections::HashSet;

use super::error::AnnotationError;
use super::masking::mask_secrets;
use super::models::{annotation_match_key, Annotation, AnnotationSpan, DetectionRule};
use super::pyformat::py_format;
use super::rules::BUILTIN_RULES;

/// Longest event text scanned in one call (a streaming window includes the
/// carried tail).
pub const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// How many code points of a match are embedded in a description.
const DESCRIPTION_TRUNCATE: usize = 80;

/// Used when a template fails to format, so the raw match (a potential secret)
/// is never embedded.
pub(super) const FALLBACK_PLACEHOLDER: &str = "<unavailable>";

/// Scans terminal event text against a set of rules. Stateless and shareable
/// across streams.
#[derive(Debug, Clone)]
pub struct PatternDetector {
    rules: Cow<'static, [DetectionRule]>,
}

impl Default for PatternDetector {
    /// A detector over [`BUILTIN_RULES`] (Python `rules=None`).
    fn default() -> Self {
        Self {
            rules: Cow::Borrowed(BUILTIN_RULES.as_slice()),
        }
    }
}

impl PatternDetector {
    /// A detector over custom `rules`; use [`Default`] for the built-ins.
    #[must_use]
    pub fn new(rules: Vec<DetectionRule>) -> Self {
        Self {
            rules: Cow::Owned(rules),
        }
    }

    /// The rules this detector applies.
    #[must_use]
    pub fn rules(&self) -> &[DetectionRule] {
        &self.rules
    }

    /// Annotations for `text`, at most one per category. Errors only for a
    /// malformed template (Python's uncaught `ValueError`) or oversized text.
    ///
    /// # Errors
    /// [`AnnotationError`].
    pub fn detect(
        &self,
        event_type: &str,
        text: &str,
        seq: i64,
    ) -> Result<Vec<Annotation>, AnnotationError> {
        Ok(self.scan(event_type, text, seq)?.0)
    }

    /// Like [`Self::detect`], also returning the end offset in code points of
    /// the furthest match (0 when nothing matches).
    ///
    /// # Errors
    /// [`AnnotationError`].
    pub fn scan(
        &self,
        event_type: &str,
        text: &str,
        seq: i64,
    ) -> Result<(Vec<Annotation>, usize), AnnotationError> {
        let mut results = Vec::new();
        let mut max_end = 0;
        if text.is_empty() {
            return Ok((results, max_end));
        }
        if text.len() > MAX_TEXT_BYTES {
            return Err(AnnotationError::TextTooLarge(text.len()));
        }
        let mut seen = HashSet::new();
        for rule in self.rules.iter() {
            if seen.contains(rule.category.as_str()) || !rule.applies_to(event_type) {
                continue;
            }
            let Some(found) = rule.pattern.find(text) else {
                continue;
            };
            seen.insert(rule.category.as_str());
            max_end = max_end.max(
                text.get(..found.end())
                    .map_or(0, |head| head.chars().count()),
            );
            // Mask the FULL match, then cut: cutting first could leave the
            // head of a key too short to be recognised.
            let match_text = rune_truncate(&mask_secrets(found.as_str()), DESCRIPTION_TRUNCATE);
            let description = match py_format(
                &rule.description_template,
                &[("match", &match_text), ("event_type", event_type)],
            ) {
                Ok(d) => d,
                Err(e) if e.caught() => format!("{}: {FALLBACK_PLACEHOLDER}", rule.label),
                Err(e) => return Err(e.into()),
            };
            results.push(Annotation {
                label: rule.label.clone(),
                description,
                severity: rule.severity.clone(),
                source: "detector".to_owned(),
                principal: "system".to_owned(),
                span: Some(AnnotationSpan {
                    from_seq: seq,
                    to_seq: seq,
                }),
                match_key: annotation_match_key(&rule.rule_id, found.as_str()),
            });
        }
        Ok((results, max_end))
    }
}

/// Python's `s[:max]` on a `str`.
pub(super) fn rune_truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}
