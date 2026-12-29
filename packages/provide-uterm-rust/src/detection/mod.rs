// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `detection` — port of the Go package of the same name (Python
//! `provide.uterm.detection`): rule schemas and JSON loading, cursor-aware
//! prompt detection, key/value extraction, declarative flow execution, screen
//! buffering and screen saving.
//!
//! Patterns and snapshots are JSON objects, mirroring the Python dicts.
//! Python regexes run on the linear-time `regex` crate, so look-around and
//! back-references are rejected exactly as Go's RE2 rejects them; see
//! [`translate_py_regex`] and [`compile_py_regex`].

mod buffer;
mod compat;
mod detector;
mod detector_compile;
mod engine;
mod error;
mod extractor;
mod flow;
mod inputtype;
mod lax;
mod limits;
mod loader;
mod models;
mod pattern;
mod rules;
mod saver;

pub use self::buffer::{system_clock, BufferManager, Clock, ScreenBuffer};
pub use self::detector::{
    normalize_prompt_region, prompt_region, Normalizer, PromptDetector, PromptDetectorBuilder,
    DEFAULT_PROMPT_REGION_TAIL_LINES,
};
pub use self::detector_compile::DetectorPatternCompileError;
pub use self::engine::{DetectionEngine, DetectionEngineBuilder, EngineHook, HookError};
pub use self::error::DetectionError;
pub use self::extractor::{extract_kv, extract_kv_with_validation};
pub use self::flow::{FlowEngine, FlowStep};
pub use self::inputtype::auto_detect_input_type;
pub use self::limits::{
    MAX_BUFFER_SIZE, MAX_FLOW_ITEMS, MAX_KV_FIELDS, MAX_PATTERNS, MAX_PATTERN_BYTES,
    MAX_REGEX_PROGRAM_BYTES, MAX_RULES_BYTES, MAX_SAVED_HASHES, MAX_SCREEN_BYTES,
};
pub use self::loader::{load_ruleset, RuleSource};
pub use self::models::{
    Pattern, PromptDetection, PromptDetectionDiagnostics, PromptMatch, Snapshot,
};
pub use self::pattern::{
    check_ruleset_re2, compile_py_regex, py_regex_escape, translate_py_regex, Re2TranslateError,
    RegexFault,
};
pub use self::rules::{
    ActionRule, FlowRule, KVExtractRule, MenuOption, MenuRule, PromptRule, RegexRule, RuleSet,
    ScreenConstraint, TimingRule, RE_MULTILINE_IGNORECASE,
};
pub use self::saver::{ScreenSaver, WriteFile};

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests_buffer_compat;
#[cfg(test)]
mod tests_corpora;
#[cfg(test)]
mod tests_corpora_prompts;
#[cfg(test)]
mod tests_detector;
#[cfg(test)]
mod tests_engine;
#[cfg(test)]
mod tests_extractor;
#[cfg(test)]
mod tests_flow;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_properties;
#[cfg(test)]
mod tests_rules;
#[cfg(test)]
mod tests_saver;
