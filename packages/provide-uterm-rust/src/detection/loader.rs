// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ruleset loading.

use std::path::{Path, PathBuf};

use super::error::DetectionError;
use super::rules::RuleSet;

/// Where a ruleset comes from, matching the reference `load_ruleset` overloads.
#[derive(Debug, Clone)]
pub enum RuleSource {
    /// An already-loaded ruleset.
    RuleSet(Box<RuleSet>),
    /// A `rules.json` file.
    Path(PathBuf),
    /// Inline JSON.
    Json(String),
}

impl From<RuleSet> for RuleSource {
    fn from(value: RuleSet) -> Self {
        Self::RuleSet(Box::new(value))
    }
}

impl From<PathBuf> for RuleSource {
    fn from(value: PathBuf) -> Self {
        Self::Path(value)
    }
}

impl From<&Path> for RuleSource {
    fn from(value: &Path) -> Self {
        Self::Path(value.to_owned())
    }
}

impl From<&str> for RuleSource {
    fn from(value: &str) -> Self {
        Self::Json(value.to_owned())
    }
}

impl From<String> for RuleSource {
    fn from(value: String) -> Self {
        Self::Json(value)
    }
}

/// Load a ruleset from any [`RuleSource`].
///
/// # Errors
/// A missing, unreadable, malformed or oversized ruleset.
pub fn load_ruleset(source: impl Into<RuleSource>) -> Result<RuleSet, DetectionError> {
    match source.into() {
        RuleSource::RuleSet(rs) => Ok(*rs),
        RuleSource::Path(path) => {
            if !path.exists() {
                return Err(DetectionError::RulesNotFound(path));
            }
            RuleSet::from_json_file(&path)
        }
        RuleSource::Json(json) => RuleSet::from_json(json.as_bytes()),
    }
}
