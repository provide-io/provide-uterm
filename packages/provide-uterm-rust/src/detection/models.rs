// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Detection result models.

use serde::Serialize;
use serde_json::{Map, Value};

use super::buffer::ScreenBuffer;

/// A screen snapshot: `screen`, `screen_hash`, `cursor_at_end`,
/// `has_trailing_space`, `cursor` (`x`/`y`), `captured_at`.
pub type Snapshot = Map<String, Value>;

/// A prompt pattern: `id`, `regex`, `input_type`, `expect_cursor_at_end`,
/// `notes`, `auto_detected`, `negative_regex`, `negative_match`,
/// `kv_extract`, `eol_pattern`.
pub type Pattern = Map<String, Value>;

/// A matched prompt pattern with its rule metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PromptMatch {
    /// The pattern's `id`.
    pub prompt_id: String,
    /// The source pattern.
    pub pattern: Pattern,
    /// Expected input type.
    pub input_type: String,
    /// End-of-line pattern.
    pub eol_pattern: String,
    /// Raw `kv_extract` config: a list, a dict, or null.
    pub kv_extract: Value,
}

/// A complete prompt-detection result.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PromptDetection {
    /// Matched prompt id.
    pub prompt_id: String,
    /// Expected input type.
    pub input_type: String,
    /// Extracted key/value data.
    pub kv_data: Map<String, Value>,
    /// The match.
    #[serde(rename = "match")]
    pub match_: Option<PromptMatch>,
    /// Set by [`DetectionEngine::process_screen`](super::DetectionEngine::process_screen).
    pub is_idle: Option<bool>,
    /// Set by [`DetectionEngine::process_screen`](super::DetectionEngine::process_screen).
    pub buffer: Option<ScreenBuffer>,
}

/// A detection result plus partial-match diagnostics.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PromptDetectionDiagnostics {
    /// The match, if any.
    #[serde(rename = "match")]
    pub match_: Option<PromptMatch>,
    /// Patterns whose regex matched but which were excluded, with reasons.
    pub regex_matched_but_failed: Vec<Map<String, Value>>,
}
