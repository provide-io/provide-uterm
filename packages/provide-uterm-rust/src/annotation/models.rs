// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Annotation data models.

use std::collections::BTreeSet;

use regex::{Match, Regex};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// The group that says whether a match of a rule counts.
const FOUND: &str = "found";

/// A contiguous range of recording event sequence numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AnnotationSpan {
    /// First sequence number of the range.
    pub from_seq: i64,
    /// Last sequence number of the range.
    pub to_seq: i64,
}

/// A single annotation marking an interesting moment in a session recording.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Annotation {
    /// Annotation label.
    pub label: String,
    /// Human-readable description.
    pub description: String,
    /// Severity name.
    pub severity: String,
    /// Producer of the annotation.
    pub source: String,
    /// Principal the annotation is attributed to.
    pub principal: String,
    /// Covered sequence range (Python `None` when absent).
    pub span: Option<AnnotationSpan>,
    /// [`annotation_match_key`] of a detector annotation, empty for any other.
    /// Never serialised: an in-process identity for dedupe.
    #[serde(skip)]
    pub match_key: String,
}

/// Identity of one detector match: lowercase hex SHA-256 of the rule id, one
/// NUL byte, then the full matched text. `matched` is bytes so that the
/// reference's `surrogatepass` encoding of a lone surrogate is expressible.
pub fn annotation_match_key(rule_id: &str, matched: impl AsRef<[u8]>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(rule_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(matched.as_ref());
    hex::encode(hasher.finalize())
}

impl Annotation {
    /// Serialise to a plain map with exactly the key set of the Python
    /// `Annotation.to_dict`.
    #[must_use]
    pub fn to_dict(&self) -> Map<String, Value> {
        let span = match self.span {
            Some(s) => json!({"from_seq": s.from_seq, "to_seq": s.to_seq}),
            None => Value::Null,
        };
        let mut out = Map::new();
        out.insert("label".into(), self.label.clone().into());
        out.insert("description".into(), self.description.clone().into());
        out.insert("severity".into(), self.severity.clone().into());
        out.insert("source".into(), self.source.clone().into());
        out.insert("principal".into(), self.principal.clone().into());
        out.insert("span".into(), span);
        out
    }
}

/// The analogue of a Python `frozenset[str]` of event types.
pub type EventTypeSet = BTreeSet<String>;

/// Build an [`EventTypeSet`].
#[must_use]
pub fn event_types(names: &[&str]) -> EventTypeSet {
    names.iter().map(|n| (*n).to_owned()).collect()
}

/// A compiled regex rule used to detect annotation-worthy events.
#[derive(Debug, Clone)]
pub struct DetectionRule {
    /// Stable rule identifier.
    pub rule_id: String,
    /// Annotation label produced by the rule.
    pub label: String,
    /// Compiled pattern.
    pub pattern: Regex,
    /// Severity of produced annotations.
    pub severity: String,
    /// Python `str.format` template over `{match}` and `{event_type}`.
    pub description_template: String,
    /// Event types the rule applies to.
    pub event_types: EventTypeSet,
    /// Dedupe category: at most one annotation per category per scan.
    pub category: String,
}

impl DetectionRule {
    /// Whether the rule applies to `event_type`.
    #[must_use]
    pub fn applies_to(&self, event_type: &str) -> bool {
        self.event_types.contains(event_type)
    }

    /// The first match in `text`.
    ///
    /// If the pattern has a group named `found`, a match in which it has no part
    /// is none, and the search goes on after it. So a pattern can pass over a
    /// text at once in which one start after the other would read all the rest
    /// in vain.
    #[must_use]
    pub fn find<'t>(&self, text: &'t str) -> Option<Match<'t>> {
        let mut names = self.pattern.capture_names().flatten();
        if !names.any(|name| name == FOUND) {
            return self.pattern.find(text);
        }
        let mut matches = self.pattern.captures_iter(text);
        matches.find(|found| found.name(FOUND).is_some())?.get(0)
    }
}
