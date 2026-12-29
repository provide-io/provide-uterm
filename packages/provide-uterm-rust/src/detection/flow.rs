// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Declarative flow execution.

use std::collections::HashMap;

use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::compat::str_or;
use super::detector::PromptDetector;
use super::error::DetectionError;
use super::extractor::extract_kv;
use super::limits::MAX_SCREEN_BYTES;
use super::models::{Pattern, PromptMatch, Snapshot};
use super::pattern::compile_py_regex;
use super::rules::{ActionRule, FlowRule, RuleSet};

/// The decision returned by [`FlowEngine::advance`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlowStep {
    /// Flow id.
    pub flow_id: String,
    /// Prompt currently showing, if any.
    pub current_prompt_id: Option<String>,
    /// Keys to send, if any.
    pub next_action: Option<String>,
    /// Whether the flow has finished.
    pub done: bool,
    /// Data extracted for the current prompt.
    pub kv_data: Map<String, Value>,
}

/// Advances named flows using prompt detectors and rule metadata.
pub struct FlowEngine {
    flows: HashMap<String, FlowRule>,
    prompt_patterns: HashMap<String, Pattern>,
    /// One detector per prompt-id set: login polls `advance` several times a
    /// second, so patterns must not be recompiled on every call.
    pub(super) detector_cache: HashMap<String, PromptDetector>,
    /// The no-flags regexes used for match positions.
    position_cache: HashMap<String, Option<Regex>>,
}

impl FlowEngine {
    /// Build a flow engine from a ruleset.
    #[must_use]
    pub fn new(ruleset: &RuleSet) -> Self {
        Self {
            flows: ruleset
                .flows
                .iter()
                .map(|f| (f.id.clone(), f.clone()))
                .collect(),
            prompt_patterns: ruleset
                .to_prompt_patterns()
                .into_iter()
                .map(|p| (str_or(&p, "id", "").to_owned(), p))
                .collect(),
            detector_cache: HashMap::new(),
            position_cache: HashMap::new(),
        }
    }

    /// The next action of `flow_id` on `screen`. When several steps match, the
    /// match closest to the tail wins; ties keep the earliest step.
    ///
    /// # Errors
    /// [`DetectionError::UnknownFlow`] or [`DetectionError::ScreenTooLarge`].
    pub fn advance(
        &mut self,
        flow_id: &str,
        screen: &str,
        cursor: Option<(i64, i64)>,
    ) -> Result<FlowStep, DetectionError> {
        if screen.len() > MAX_SCREEN_BYTES {
            return Err(DetectionError::ScreenTooLarge(screen.len()));
        }
        let flow = self
            .flows
            .get(flow_id)
            .cloned()
            .ok_or_else(|| DetectionError::UnknownFlow(flow_id.to_owned()))?;
        let snapshot = snapshot_for(screen, cursor);

        let mut best: Option<((usize, i64), usize, PromptMatch)> = None;
        for (index, action) in flow.steps.iter().enumerate() {
            let ids = candidate_prompt_ids(action);
            let Some(found) = self.detect_prompt(&snapshot, &ids) else {
                continue;
            };
            let position = self.match_position(screen, &found.prompt_id);
            if best.as_ref().is_none_or(|b| position > b.0) {
                best = Some((position, index, found));
            }
        }
        let mut step = FlowStep {
            flow_id: flow.id.clone(),
            ..FlowStep::default()
        };
        let Some((_, index, found)) = best else {
            return Ok(step);
        };

        let action = &flow.steps[index];
        step.kv_data = self
            .prompt_patterns
            .get(&found.prompt_id)
            .and_then(|p| p.get("kv_extract"))
            .and_then(|kv| extract_kv(screen, kv))
            .unwrap_or_default();
        step.done = is_terminal(action, index + 1 == flow.steps.len());
        if !step.done && action.kind == "send_keys" {
            step.next_action.clone_from(&action.keys);
        }
        step.current_prompt_id = Some(found.prompt_id);
        Ok(step)
    }

    /// Ranking key `(end, -start)` of the prompt's tail-most match, or
    /// `(len(screen), 0)` (tail-most) when its regex finds nothing.
    pub(super) fn match_position(&mut self, screen: &str, prompt_id: &str) -> (usize, i64) {
        let patterns = &self.prompt_patterns;
        let re = self
            .position_cache
            .entry(prompt_id.to_owned())
            .or_insert_with(|| {
                patterns
                    .get(prompt_id)
                    .and_then(|p| compile_py_regex(str_or(p, "regex", ""), "").ok())
            });
        re.as_ref()
            .and_then(|re| {
                re.find_iter(screen)
                    .map(|m| (m.end(), -i64::try_from(m.start()).unwrap_or(i64::MAX)))
                    .max()
            })
            .unwrap_or((screen.len(), 0))
    }

    pub(super) fn detect_prompt(
        &mut self,
        snapshot: &Snapshot,
        prompt_ids: &[String],
    ) -> Option<PromptMatch> {
        if prompt_ids.is_empty() {
            return None;
        }
        let key = prompt_ids.join("\0");
        if !self.detector_cache.contains_key(&key) {
            let patterns: Vec<Pattern> = prompt_ids
                .iter()
                .filter_map(|id| self.prompt_patterns.get(id).cloned())
                .collect();
            if patterns.is_empty() {
                return None;
            }
            self.detector_cache
                .insert(key.clone(), PromptDetector::new(patterns));
        }
        self.detector_cache.get(&key)?.detect_prompt(snapshot)
    }
}

pub(super) fn candidate_prompt_ids(action: &ActionRule) -> Vec<String> {
    let mut ids = action.gate_prompts.clone();
    if let Some(expected) = action.expects_prompt.as_ref().filter(|e| !e.is_empty()) {
        if !ids.contains(expected) {
            ids.push(expected.clone());
        }
    }
    ids
}

pub(super) fn is_terminal(action: &ActionRule, is_last: bool) -> bool {
    action.kind == "noop" || (is_last && action.keys.is_none())
}

pub(super) fn snapshot_for(screen: &str, cursor: Option<(i64, i64)>) -> Snapshot {
    let (x, y) = cursor.unwrap_or_else(|| {
        (
            0,
            i64::try_from(screen.matches('\n').count()).unwrap_or(i64::MAX),
        )
    });
    let value = json!({
        "screen": screen,
        "screen_hash": hex::encode(Sha256::digest(screen.as_bytes())),
        "cursor_at_end": true,
        "has_trailing_space": screen.ends_with(' '),
        "cursor": {"x": x, "y": y},
    });
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}
