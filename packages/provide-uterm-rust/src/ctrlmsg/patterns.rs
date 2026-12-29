// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Server-driven clickable text patterns and their owner-scoped registry.

use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use super::{CtrlMsgError, Payload, VALID_LINK_ACTIONS};

/// One clickable text pattern. Build with [`LinkPattern::new`], which
/// validates the action, then the `with_*` methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPattern {
    /// JavaScript regex source.
    pub pattern: String,
    /// What a click does: `cmd`, `url`, `key` or `focus`.
    pub action: String,
    /// Stable identifier for replace/unregister.
    pub id: Option<String>,
    /// Regex flags (default `"g"`).
    pub flags: String,
    /// Clickable capture group; 0 is the whole match.
    pub group: i64,
    /// Click payload template.
    pub payload: String,
    /// Hover tooltip template.
    pub hover: String,
    /// CSS class for highlighted ranges.
    pub class: String,
}

impl LinkPattern {
    /// Creates a pattern with default flags and no optional fields.
    ///
    /// # Errors
    ///
    /// When `action` is not `cmd`, `url`, `key` or `focus`.
    pub fn new(
        pattern: impl Into<String>,
        action: impl Into<String>,
    ) -> Result<Self, CtrlMsgError> {
        let action = action.into();
        if !VALID_LINK_ACTIONS.contains(&action.as_str()) {
            return Err(CtrlMsgError::InvalidAction(action));
        }
        Ok(Self {
            pattern: pattern.into(),
            action,
            id: None,
            flags: "g".to_owned(),
            group: 0,
            payload: String::new(),
            hover: String::new(),
            class: String::new(),
        })
    }

    /// Sets the stable identifier.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Overrides the regex flags.
    #[must_use]
    pub fn with_flags(mut self, flags: impl Into<String>) -> Self {
        self.flags = flags.into();
        self
    }

    /// Sets the clickable capture group.
    #[must_use]
    pub fn with_group(mut self, group: i64) -> Self {
        self.group = group;
        self
    }

    /// Sets the click payload template.
    #[must_use]
    pub fn with_payload(mut self, payload: impl Into<String>) -> Self {
        self.payload = payload.into();
        self
    }

    /// Sets the hover tooltip template.
    #[must_use]
    pub fn with_hover(mut self, hover: impl Into<String>) -> Self {
        self.hover = hover.into();
        self
    }

    /// Sets the CSS class.
    #[must_use]
    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        self.class = class.into();
        self
    }

    /// The wire form, holding only fields that differ from their defaults.
    #[must_use]
    pub fn to_frame_entry(&self) -> Payload {
        let mut entry = Payload::new();
        let mut put = |key: &str, value: Value| entry.insert(key.to_owned(), value);
        put("pattern", self.pattern.as_str().into());
        put("action", self.action.as_str().into());
        if let Some(id) = &self.id {
            put("id", id.as_str().into());
        }
        if self.flags != "g" {
            put("flags", self.flags.as_str().into());
        }
        if self.group != 0 {
            put("group", self.group.into());
        }
        for (key, value) in [
            ("payload", &self.payload),
            ("hover", &self.hover),
            ("class", &self.class),
        ] {
            if !value.is_empty() {
                put(key, value.as_str().into());
            }
        }
        entry
    }
}

/// The active link patterns of one owner, in insertion order.
///
/// Registering an id that already exists replaces that pattern in place.
/// Patterns without an id are appended and can only be removed by
/// [`clear`](Self::clear). Safe to share between threads.
#[derive(Debug, Default)]
pub struct LinkPatternRegistry {
    patterns: Mutex<Vec<LinkPattern>>,
}

impl LinkPatternRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// No operation leaves the list half-updated, so a poisoned lock is still
    /// consistent.
    fn lock(&self) -> MutexGuard<'_, Vec<LinkPattern>> {
        self.patterns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds `pattern`, replacing any with the same id.
    pub fn register(&self, pattern: LinkPattern) {
        let mut patterns = self.lock();
        let existing = patterns
            .iter_mut()
            .find(|p| p.id.is_some() && p.id == pattern.id);
        match existing {
            Some(slot) => *slot = pattern,
            None => patterns.push(pattern),
        }
    }

    /// Removes the pattern registered under `id`, reporting whether there was
    /// one.
    pub fn unregister(&self, id: &str) -> bool {
        let mut patterns = self.lock();
        let position = patterns.iter().position(|p| p.id.as_deref() == Some(id));
        position.map(|i| patterns.remove(i)).is_some()
    }

    /// Removes every pattern.
    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Every active pattern in insertion order.
    #[must_use]
    pub fn get_all(&self) -> Vec<LinkPattern> {
        self.lock().clone()
    }

    /// A `link_patterns` payload carrying the full active set.
    #[must_use]
    pub fn sync_payload(&self) -> Payload {
        let entries: Vec<Value> = self
            .lock()
            .iter()
            .map(|p| p.to_frame_entry().into())
            .collect();
        let mut msg = Payload::new();
        msg.insert("type".to_owned(), "link_patterns".into());
        msg.insert("patterns".to_owned(), entries.into());
        msg
    }
}
