// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The rule-based detection engine.

use serde_json::{json, Map, Value};

use super::buffer::{system_clock, BufferManager, Clock, ScreenBuffer};
use super::compat::{py_truthy, str_or};
use super::detector::{Normalizer, PromptDetector};
use super::error::DetectionError;
use super::extractor::extract_kv;
use super::loader::{load_ruleset, RuleSource};
use super::models::{PromptDetection, PromptDetectionDiagnostics, PromptMatch, Snapshot};
use super::saver::ScreenSaver;

/// A hook failure; swallowed so one hook cannot abort the pipeline.
pub type HookError = Box<dyn std::error::Error + Send + Sync>;

/// Called after each [`DetectionEngine::process_screen`] with
/// `(snapshot, detection, buffer, is_idle)`.
pub type EngineHook = Box<
    dyn FnMut(&Snapshot, Option<&PromptDetection>, &ScreenBuffer, bool) -> Result<(), HookError>
        + Send,
>;

/// Prompt detection and data extraction driven by a ruleset.
pub struct DetectionEngine {
    normalizer: Option<Normalizer>,
    enabled: bool,
    last_fingerprint: String,
    last_match: Option<PromptMatch>,
    detector: PromptDetector,
    buffer_manager: BufferManager,
    idle_threshold: f64,
    screen_saver: Option<ScreenSaver>,
    namespace: String,
    hooks: Vec<EngineHook>,
}

/// Configures a [`DetectionEngine`].
pub struct DetectionEngineBuilder {
    normalizer: Option<Normalizer>,
    buffer_size: usize,
    idle_threshold: f64,
    screen_saver: Option<ScreenSaver>,
    namespace: String,
    clock: Clock,
}

impl Default for DetectionEngineBuilder {
    fn default() -> Self {
        Self {
            normalizer: None,
            buffer_size: 50,
            idle_threshold: 2.0,
            screen_saver: None,
            namespace: String::new(),
            clock: system_clock(),
        }
    }
}

impl DetectionEngineBuilder {
    /// Set the prompt-region normalizer.
    #[must_use]
    pub fn normalizer(mut self, f: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        self.normalizer = Some(std::sync::Arc::new(f));
        self
    }

    /// Screen buffer capacity (default 50).
    #[must_use]
    pub fn buffer_size(mut self, n: usize) -> Self {
        self.buffer_size = n;
        self
    }

    /// Idle threshold in seconds (default 2.0).
    #[must_use]
    pub fn idle_threshold(mut self, seconds: f64) -> Self {
        self.idle_threshold = seconds;
        self
    }

    /// Attach a screen saver.
    #[must_use]
    pub fn screen_saver(mut self, saver: ScreenSaver) -> Self {
        self.screen_saver = Some(saver);
        self
    }

    /// Game/namespace identifier.
    #[must_use]
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }

    /// Clock used for buffering and idle detection.
    #[must_use]
    pub fn clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Load the rules and build the engine.
    ///
    /// # Errors
    /// Invalid rules, buffer size or idle threshold.
    pub fn build(self, rules: impl Into<RuleSource>) -> Result<DetectionEngine, DetectionError> {
        if !(self.idle_threshold.is_finite() && self.idle_threshold >= 0.0) {
            return Err(DetectionError::InvalidParameter(
                "idle threshold must be finite and not negative".into(),
            ));
        }
        let buffer_manager = BufferManager::with_clock(self.buffer_size, self.clock)?;
        let ruleset = load_ruleset(rules)?;
        Ok(DetectionEngine {
            detector: detector_for(ruleset.to_prompt_patterns(), self.normalizer.clone()),
            normalizer: self.normalizer,
            enabled: true,
            last_fingerprint: String::new(),
            last_match: None,
            buffer_manager,
            idle_threshold: self.idle_threshold,
            screen_saver: self.screen_saver,
            namespace: self.namespace,
            hooks: Vec::new(),
        })
    }
}

fn detector_for(
    patterns: Vec<super::models::Pattern>,
    normalizer: Option<Normalizer>,
) -> PromptDetector {
    let mut detector = PromptDetector::new(patterns);
    detector.normalizer = normalizer;
    detector
}

impl DetectionEngine {
    /// An engine with default settings.
    ///
    /// # Errors
    /// Invalid rules.
    pub fn new(rules: impl Into<RuleSource>) -> Result<Self, DetectionError> {
        DetectionEngineBuilder::default().build(rules)
    }

    /// Configure an engine.
    #[must_use]
    pub fn builder() -> DetectionEngineBuilder {
        DetectionEngineBuilder::default()
    }

    /// Detect a prompt and extract its data; `None` when nothing matched or
    /// the engine is disabled.
    pub fn sync_process_screen(&mut self, snapshot: &Snapshot) -> Option<PromptDetection> {
        if !self.enabled {
            return None;
        }
        let fingerprint = self.detector.prompt_fingerprint(snapshot);
        if fingerprint.is_empty() || fingerprint != self.last_fingerprint {
            self.last_match = self.detector.detect_prompt(snapshot);
            self.last_fingerprint = fingerprint;
        }
        let found = self.last_match.clone()?;
        let mut kv_data = Map::new();
        if py_truthy(Some(&found.kv_extract)) {
            let screen = str_or(snapshot, "screen", "");
            if let Some(extracted) = extract_kv(screen, &found.kv_extract) {
                kv_data = extracted;
            }
        }
        Some(PromptDetection {
            prompt_id: found.prompt_id.clone(),
            input_type: found.input_type.clone(),
            kv_data,
            match_: Some(found),
            is_idle: None,
            buffer: None,
        })
    }

    /// Detection with buffering, idle detection, screen saving and hooks.
    pub fn process_screen(&mut self, snapshot: &Snapshot) -> Option<PromptDetection> {
        let mut buffer = self.buffer_manager.add_screen(snapshot);
        let is_idle = self.buffer_manager.detect_idle_state(self.idle_threshold);

        let mut detection = self.sync_process_screen(snapshot);
        if let Some(found) = detection.as_ref().and_then(|d| d.match_.as_ref()) {
            self.buffer_manager.mark_latest(&found.prompt_id);
            buffer.matched_prompt_id.clone_from(&found.prompt_id);
        }
        if let Some(saver) = self.screen_saver.as_mut() {
            let prompt_id = detection.as_ref().map_or("", |d| d.prompt_id.as_str());
            // A saver failure must not discard the detection.
            let _ = saver.save_screen(snapshot, prompt_id, false);
        }
        if let Some(d) = detection.as_mut() {
            d.is_idle = Some(is_idle);
            d.buffer = Some(buffer.clone());
        }
        for hook in &mut self.hooks {
            let _ = hook(snapshot, detection.as_ref(), &buffer, is_idle);
        }
        detection
    }

    /// Register a hook.
    pub fn add_hook(&mut self, hook: EngineHook) {
        self.hooks.push(hook);
    }

    /// Number of registered hooks.
    #[must_use]
    pub fn hook_count(&self) -> usize {
        self.hooks.len()
    }

    /// Whether the screen has been stable for the idle threshold.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.buffer_manager.detect_idle_state(self.idle_threshold)
    }

    /// Game/namespace identifier.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Update the namespace, propagating it to the screen saver.
    ///
    /// # Errors
    /// The saver refuses a namespace that is not a single path component; both
    /// keep their old value.
    pub fn set_namespace(&mut self, namespace: &str) -> Result<(), DetectionError> {
        if let Some(saver) = self.screen_saver.as_mut() {
            saver.set_namespace(namespace)?;
        }
        namespace.clone_into(&mut self.namespace);
        Ok(())
    }

    /// The attached screen saver.
    #[must_use]
    pub fn screen_saver(&self) -> Option<&ScreenSaver> {
        self.screen_saver.as_ref()
    }

    /// The attached screen saver, mutably.
    pub fn screen_saver_mut(&mut self) -> Option<&mut ScreenSaver> {
        self.screen_saver.as_mut()
    }

    /// Screen-saver status.
    #[must_use]
    pub fn get_screen_saver_status(&self) -> Map<String, Value> {
        let status = match &self.screen_saver {
            None => json!({"enabled": false}),
            Some(saver) => json!({
                "enabled": saver.enabled(),
                "screens_dir": saver.get_screens_dir().to_string_lossy(),
                "saved_count": saver.get_saved_count(),
                "namespace": Some(saver.namespace()).filter(|name| !name.is_empty()),
            }),
        };
        match status {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    /// Enable or disable the screen saver, if present.
    pub fn set_screen_saving(&mut self, enabled: bool) {
        if let Some(saver) = self.screen_saver.as_mut() {
            saver.set_enabled(enabled);
        }
    }

    /// Internal state for debugging.
    #[must_use]
    pub fn debug_state(&self) -> Value {
        let recent = self.buffer_manager.get_recent(1);
        let (is_idle, last_change) = recent.first().map_or((false, 0.0), |last| {
            (self.is_idle(), last.time_since_last_change)
        });
        let saver = self
            .screen_saver
            .as_ref()
            .map(|_| self.get_screen_saver_status());
        json!({
            "idle_threshold_s": self.idle_threshold,
            "namespace": self.namespace,
            "screen_buffer": {
                "size": self.buffer_manager.len(),
                "max_size": self.buffer_manager.max_size(),
                "is_idle": is_idle,
                "last_change_seconds_ago": last_change,
            },
            "screen_saver": saver,
        })
    }

    /// Detect with partial-match diagnostics.
    #[must_use]
    pub fn detect_with_diagnostics(&self, snapshot: &Snapshot) -> PromptDetectionDiagnostics {
        self.detector.detect_prompt_with_diagnostics(snapshot)
    }

    /// Hot-reload rules; on failure the old rules remain active.
    ///
    /// # Errors
    /// Invalid rules.
    pub fn reload_rules(&mut self, rules: impl Into<RuleSource>) -> Result<(), DetectionError> {
        let ruleset = load_ruleset(rules)?;
        self.detector = detector_for(ruleset.to_prompt_patterns(), self.normalizer.clone());
        self.last_fingerprint.clear();
        self.last_match = None;
        Ok(())
    }

    /// The underlying detector.
    #[must_use]
    pub fn detector(&self) -> &PromptDetector {
        &self.detector
    }

    /// Number of patterns.
    #[must_use]
    pub fn pattern_count(&self) -> usize {
        self.detector.pattern_count()
    }

    /// Whether screens are processed.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Toggle screen processing.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
}
