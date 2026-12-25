// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Rule-driven stream redaction. Port of
//! `provide.uterm.server.bridge.hub.redaction.StreamRedactor`.

use super::pattern::{substitute, PyPattern};
use super::{RedactionError, MAX_RULES};

/// The reference model's default replacement.
pub const DEFAULT_REPLACEMENT: &str = "[REDACTED]";

/// A regex pattern and what its matches become.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionRule {
    /// A Python-dialect regular expression.
    pub pattern: String,
    /// Inserted literally in place of each match.
    pub replacement: String,
}

impl RedactionRule {
    /// A rule with the given replacement.
    pub fn new(pattern: impl Into<String>, replacement: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            replacement: replacement.into(),
        }
    }
}

/// Applies a set of rules in a single pass: at each position the first rule
/// that matches wins, and replaced text is never rescanned.
#[derive(Debug, Default)]
pub struct StreamRedactor {
    rules: Vec<(PyPattern, String)>,
}

impl StreamRedactor {
    /// Compile `rules`. A rule whose pattern does not compile is skipped, as
    /// the reference skips one `re` rejects.
    ///
    /// # Errors
    /// [`RedactionError::TooManyRules`] or [`RedactionError::PatternTooLong`]:
    /// dropping an oversized rule would silently stop redacting.
    pub fn new(rules: &[RedactionRule]) -> Result<Self, RedactionError> {
        if rules.len() > MAX_RULES {
            return Err(RedactionError::TooManyRules);
        }
        let mut compiled = Vec::with_capacity(rules.len());
        for rule in rules {
            match PyPattern::new(&rule.pattern) {
                Ok(pattern) => compiled.push((pattern, rule.replacement.clone())),
                Err(RedactionError::Pattern(_)) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(Self { rules: compiled })
    }

    /// Redact `data`.
    #[must_use]
    pub fn redact(&self, data: &str) -> String {
        let rules: Vec<(&PyPattern, &str)> =
            self.rules.iter().map(|(p, r)| (p, r.as_str())).collect();
        substitute(&rules, data)
    }
}
