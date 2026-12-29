// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Rule schemas for prompts, menus and flows.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};

use super::error::DetectionError;
use super::lax;
use super::limits::{MAX_FLOW_ITEMS, MAX_KV_FIELDS, MAX_PATTERNS, MAX_RULES_BYTES};
use super::models::Pattern;
use super::pattern::py_regex_escape;

/// Python's `re.MULTILINE | re.IGNORECASE`, the default rule flags.
pub const RE_MULTILINE_IGNORECASE: i64 = 10;

fn default_flags() -> i64 {
    RE_MULTILINE_IGNORECASE
}

fn regex_mode() -> String {
    "regex".into()
}

fn string_type() -> String {
    "string".into()
}

fn unknown_kind() -> String {
    "unknown".into()
}

fn multi_key() -> String {
    "multi_key".into()
}

fn version() -> String {
    "1.0".into()
}

const MATCH_MODES: [&str; 3] = ["regex", "contains", "exact"];
const INPUT_TYPES: [&str; 5] = ["single_key", "multi_key", "any_key", "menu_choice", "none"];
const PROMPT_KINDS: [&str; 8] = [
    "login_name",
    "login_pass",
    "game_pass",
    "pause",
    "confirm",
    "menu",
    "input",
    "unknown",
];
const ACTION_KINDS: [&str; 3] = ["send_keys", "wait", "noop"];

fn de_match_mode<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    lax::choice(d, &MATCH_MODES)
}

fn de_input_type<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    lax::choice(d, &INPUT_TYPES)
}

fn de_prompt_kind<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    lax::choice(d, &PROMPT_KINDS)
}

fn de_action_kind<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    lax::choice(d, &ACTION_KINDS)
}

/// A match pattern with a mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegexRule {
    /// Pattern text.
    pub pattern: String,
    /// Python `re` flags.
    #[serde(default = "default_flags", deserialize_with = "lax::int")]
    pub flags: i64,
    /// `regex`, `contains` or `exact`.
    #[serde(default = "regex_mode", deserialize_with = "de_match_mode")]
    pub match_mode: String,
}

impl RegexRule {
    /// The regex string, `None` for an unrecognised `match_mode`.
    #[must_use]
    pub fn to_regex(&self) -> Option<String> {
        match self.match_mode.as_str() {
            "regex" => Some(self.pattern.clone()),
            "contains" => Some(py_regex_escape(&self.pattern)),
            "exact" => Some(format!("^{}$", py_regex_escape(&self.pattern))),
            _ => None,
        }
    }
}

/// Where a prompt may appear on screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenConstraint {
    /// Require the cursor at the end of content.
    #[serde(deserialize_with = "lax::flag")]
    pub expect_cursor_at_end: bool,
    /// Minimum cursor row.
    #[serde(deserialize_with = "lax::maybe_int")]
    pub cursor_row_min: Option<i64>,
    /// Maximum cursor row.
    #[serde(deserialize_with = "lax::maybe_int")]
    pub cursor_row_max: Option<i64>,
    /// Minimum cursor column.
    #[serde(deserialize_with = "lax::maybe_int")]
    pub cursor_col_min: Option<i64>,
    /// Maximum cursor column.
    #[serde(deserialize_with = "lax::maybe_int")]
    pub cursor_col_max: Option<i64>,
}

impl Default for ScreenConstraint {
    fn default() -> Self {
        Self {
            expect_cursor_at_end: true,
            cursor_row_min: None,
            cursor_row_max: None,
            cursor_col_min: None,
            cursor_col_max: None,
        }
    }
}

/// One key/value extraction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KVExtractRule {
    /// Output field name.
    pub field: String,
    /// Extraction regex.
    pub regex: String,
    /// `string`, `int`, `float` or `bool`.
    #[serde(rename = "type", default = "string_type")]
    pub kind: String,
    /// Python `re` flags.
    #[serde(default = "default_flags", deserialize_with = "lax::int")]
    pub flags: i64,
    /// Validation constraints. `validate` counts where both names are there.
    #[serde(default)]
    pub validate: Option<Map<String, Value>>,
    /// Whether the field must be found.
    #[serde(default, deserialize_with = "lax::flag")]
    pub required: bool,
}

/// The reference knows `validate` by the name of its attribute, too.
fn kv_rules<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<KVExtractRule>, D::Error> {
    let mut rules: Vec<Map<String, Value>> = Vec::deserialize(d)?;
    for rule in &mut rules {
        if let Some(validate) = rule.remove("validate_rule") {
            rule.entry("validate").or_insert(validate);
        }
    }
    let rules = rules.into_iter().map(Value::Object);
    let rules: Result<_, _> = rules.map(serde_json::from_value).collect();
    rules.map_err(serde::de::Error::custom)
}

/// One detectable prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptRule {
    /// Prompt id.
    pub id: String,
    /// Prompt kind.
    #[serde(default = "unknown_kind", deserialize_with = "de_prompt_kind")]
    pub kind: String,
    /// Expected input type.
    #[serde(default = "multi_key", deserialize_with = "de_input_type")]
    pub input_type: String,
    /// Positive match.
    #[serde(rename = "match", deserialize_with = "lax::table")]
    pub match_: RegexRule,
    /// Screen constraint.
    #[serde(default, deserialize_with = "lax::table")]
    pub screen: ScreenConstraint,
    /// Data to extract.
    #[serde(default, deserialize_with = "kv_rules")]
    pub kv_extract: Vec<KVExtractRule>,
    /// Free-form notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Excluding match.
    #[serde(default, deserialize_with = "lax::maybe_table")]
    pub negative_match: Option<RegexRule>,
    /// Action taken by default.
    #[serde(default, deserialize_with = "lax::maybe_table")]
    pub default_action: Option<ActionRule>,
}

/// A selectable menu option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuOption {
    /// Key to press.
    pub key: String,
    /// Label shown.
    pub label: String,
}

/// A menu prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuRule {
    /// Menu id.
    pub id: String,
    /// Title match.
    #[serde(default, deserialize_with = "lax::maybe_table")]
    pub title_match: Option<RegexRule>,
    /// Prompt match.
    #[serde(deserialize_with = "lax::table")]
    pub prompt_match: RegexRule,
    /// Options.
    #[serde(default, deserialize_with = "lax::tables")]
    pub options: Vec<MenuOption>,
    /// Free-form notes.
    #[serde(default)]
    pub notes: Option<String>,
}

/// Action timing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimingRule {
    /// Minimum wait.
    #[serde(deserialize_with = "lax::int")]
    pub min_wait_ms: i64,
    /// Maximum wait.
    #[serde(deserialize_with = "lax::int")]
    pub max_wait_ms: i64,
    /// Retry interval.
    #[serde(deserialize_with = "lax::int")]
    pub retry_ms: i64,
    /// Wait for a stable screen.
    #[serde(deserialize_with = "lax::flag")]
    pub require_stable_screen: bool,
}

impl Default for TimingRule {
    fn default() -> Self {
        Self {
            min_wait_ms: 0,
            max_wait_ms: 8000,
            retry_ms: 250,
            require_stable_screen: true,
        }
    }
}

/// One step of a flow.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionRule {
    /// Step id.
    pub id: String,
    /// `send_keys`, `wait` or `noop`.
    #[serde(deserialize_with = "de_action_kind")]
    pub kind: String,
    /// Keys to send.
    #[serde(default)]
    pub keys: Option<String>,
    /// Prompt the step expects.
    #[serde(default)]
    pub expects_prompt: Option<String>,
    /// Timing.
    #[serde(default, deserialize_with = "lax::table")]
    pub timing: TimingRule,
    /// Prompts gating the step.
    #[serde(default)]
    pub gate_prompts: Vec<String>,
    /// Matches that block the step.
    #[serde(default, deserialize_with = "lax::tables")]
    pub block_if_matches: Vec<RegexRule>,
}

/// A named sequence of actions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowRule {
    /// Flow id.
    pub id: String,
    /// Description.
    pub description: String,
    /// Steps.
    #[serde(deserialize_with = "lax::tables")]
    pub steps: Vec<ActionRule>,
}

/// The collection loaded from `rules.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleSet {
    /// Schema version.
    #[serde(default = "version")]
    pub version: String,
    /// Game/namespace (required).
    pub game: String,
    /// Prompts, specific before generic.
    #[serde(default, deserialize_with = "lax::tables")]
    pub prompts: Vec<PromptRule>,
    /// Menus.
    #[serde(default, deserialize_with = "lax::tables")]
    pub menus: Vec<MenuRule>,
    /// Flows.
    #[serde(default, deserialize_with = "lax::tables")]
    pub flows: Vec<FlowRule>,
    /// Free-form metadata.
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

impl RuleSet {
    /// An empty ruleset for `game`.
    pub fn new(game: impl Into<String>) -> Self {
        Self {
            version: version(),
            game: game.into(),
            prompts: Vec::new(),
            menus: Vec::new(),
            flows: Vec::new(),
            metadata: Map::new(),
        }
    }

    /// Parse and validate JSON.
    ///
    /// # Errors
    /// Malformed rules, or rules beyond the documented limits.
    pub fn from_json(data: &[u8]) -> Result<Self, DetectionError> {
        if data.len() > MAX_RULES_BYTES {
            return Err(DetectionError::RulesLimit(format!(
                "rules exceed {MAX_RULES_BYTES} bytes"
            )));
        }
        let rules: Self = lax::table(&mut serde_json::Deserializer::from_slice(data))?;
        rules.check_limits()?;
        Ok(rules)
    }

    fn check_limits(&self) -> Result<(), DetectionError> {
        let kv = self.prompts.iter().map(|p| p.kv_extract.len()).max();
        let steps = self.flows.iter().map(|f| f.steps.len()).max();
        for (what, len, max) in [
            ("prompts", self.prompts.len(), MAX_PATTERNS),
            ("menus", self.menus.len(), MAX_PATTERNS),
            ("flows", self.flows.len(), MAX_FLOW_ITEMS),
            ("steps in a flow", steps.unwrap_or(0), MAX_FLOW_ITEMS),
            ("kv_extract fields", kv.unwrap_or(0), MAX_KV_FIELDS),
        ] {
            if len > max {
                return Err(DetectionError::RulesLimit(format!(
                    "{len} {what} exceeds {max}"
                )));
            }
        }
        Ok(())
    }

    /// Load from a file.
    ///
    /// # Errors
    /// [`DetectionError::Load`] when unreadable or invalid.
    pub fn from_json_file(path: &Path) -> Result<Self, DetectionError> {
        let fail = |reason: String| DetectionError::Load {
            path: path.to_owned(),
            reason,
        };
        let mut data = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| {
                // One byte over the limit is enough to be rejected.
                file.take(MAX_RULES_BYTES as u64 + 1).read_to_end(&mut data)
            })
            .map_err(|e| fail(e.to_string()))?;
        Self::from_json(&data).map_err(|e| fail(e.to_string()))
    }

    /// The prompts as detector pattern maps, in order.
    pub fn to_prompt_patterns(&self) -> Vec<Pattern> {
        self.prompts.iter().map(to_pattern).collect()
    }
}

fn to_pattern(prompt: &PromptRule) -> Pattern {
    let mut pattern = Pattern::new();
    pattern.insert("id".into(), prompt.id.clone().into());
    let regex = prompt.match_.to_regex().unwrap_or_default();
    pattern.insert("regex".into(), regex.into());
    pattern.insert("input_type".into(), prompt.input_type.clone().into());
    pattern.insert(
        "expect_cursor_at_end".into(),
        prompt.screen.expect_cursor_at_end.into(),
    );
    let notes = prompt.notes.clone().unwrap_or_default();
    pattern.insert("notes".into(), notes.into());
    pattern.insert("auto_detected".into(), false.into());
    if let Some(negative) = &prompt.negative_match {
        let regex = negative.to_regex().unwrap_or_default();
        pattern.insert("negative_regex".into(), regex.into());
    }
    if !prompt.kv_extract.is_empty() {
        let items: Vec<Value> = prompt
            .kv_extract
            .iter()
            .map(|item| {
                json!({
                    "field": item.field,
                    "regex": item.regex,
                    "type": item.kind,
                    "flags": item.flags,
                    "validate": item.validate,
                    "required": item.required,
                })
            })
            .collect();
        pattern.insert("kv_extract".into(), items.into());
    }
    pattern
}
