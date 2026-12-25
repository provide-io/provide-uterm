// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Scenario files, of which only what a driver acts on is read.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

/// Largest scenario file read.
pub const MAX_SCENARIO_BYTES: u64 = 1024 * 1024;
/// Most times a step is performed, as in the scenario schema.
pub const MAX_REPEAT: u32 = 200;
/// How long a run may take when the scenario does not say.
const DEFAULT_TIMEOUT_MS: u64 = 15_000;
/// Who takes a lease when the step does not say.
const DEFAULT_OWNER: &str = "operator";
/// How long a lease runs when the step does not say, in seconds.
const DEFAULT_LEASE_S: u32 = 90;
/// How many session events are asked for when the step does not say.
const DEFAULT_EVENTS_LIMIT: u32 = 100;

/// Why a scenario cannot be run at all.
#[derive(Debug, thiserror::Error)]
pub enum ScenarioError {
    /// The file cannot be read.
    #[error("cannot read the scenario: {0}")]
    Read(#[from] std::io::Error),
    /// The file is over [`MAX_SCENARIO_BYTES`].
    #[error("scenario exceeds {MAX_SCENARIO_BYTES} bytes")]
    TooLarge,
    /// It is not a scenario.
    #[error("scenario is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// It has no id.
    #[error("scenario has no id")]
    NoId,
    /// There is nothing to do.
    #[error("scenario has no steps")]
    NoSteps,
    /// A step is to be done too often.
    #[error("step {0} is repeated more than {MAX_REPEAT} times")]
    TooOften(String),
}

/// One scenario.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Scenario {
    /// Its id.
    #[serde(default)]
    pub id: String,
    /// How long the whole run may take, in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// The capabilities a driver must have to run it.
    #[serde(default)]
    pub requires: Vec<String>,
    /// What to do, in order.
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// One thing to do. Any text but the id and the action may be a reference to
/// what an earlier step has recorded.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Step {
    /// What its observation is called.
    #[serde(default)]
    pub id: String,
    /// What to do.
    #[serde(default)]
    pub action: String,
    /// The credentials: `token`, `none` or `bad`.
    pub auth: Option<String>,
    /// The path of `http_get` and `http_post`.
    pub path: Option<String>,
    /// The session acted on.
    pub session_id: Option<String>,
    /// The worker whose lease is acted on.
    pub worker_id: Option<String>,
    /// The lease.
    pub hijack_id: Option<String>,
    /// Who takes the lease.
    pub owner: Option<String>,
    /// How long the lease runs, in seconds.
    pub lease_s: Option<u32>,
    /// What `hijack_send` types.
    pub keys: Option<String>,
    /// The mode `set_input_mode` sets.
    pub input_mode: Option<String>,
    /// How many events `session_events` asks for.
    pub limit: Option<u32>,
    /// The body of `http_post`. One that is `null` is sent as `null`.
    #[serde(default, deserialize_with = "present")]
    pub body: Option<Value>,
    /// How often to do it.
    pub repeat: Option<u32>,
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// `value`, unless it is not there or empty.
fn given(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str).filter(|value| !value.is_empty())
}

impl Step {
    /// What the step's observations are called. A step that is done once goes
    /// by its id; a repeated one numbers each time from 0, for which time the
    /// answer changed is what it is there to measure.
    pub(super) fn observation_ids(&self) -> Vec<String> {
        match self.repeat {
            Some(times @ 2..) => (0..times).map(|n| format!("{}.{n}", self.id)).collect(),
            _ => vec![self.id.clone()],
        }
    }

    pub(super) fn owner(&self) -> &str {
        given(self.owner.as_ref()).unwrap_or(DEFAULT_OWNER)
    }

    pub(super) fn lease_s(&self) -> u32 {
        self.lease_s.unwrap_or(DEFAULT_LEASE_S)
    }

    pub(super) fn limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_EVENTS_LIMIT)
    }

    /// An argument the action cannot do without.
    pub(super) fn required<'a>(
        &self,
        name: &str,
        value: Option<&'a String>,
    ) -> Result<&'a str, String> {
        given(value).ok_or_else(|| format!("action {} requires {name}", self.action))
    }
}

impl Scenario {
    /// Reads a scenario. Fields it does not know are ignored, so that the
    /// harness can add some.
    ///
    /// # Errors
    ///
    /// When it is not one, or says nothing to do.
    pub fn parse(data: &[u8]) -> Result<Self, ScenarioError> {
        // An array would pass for its fields in their order.
        let fields: Map<String, Value> = serde_json::from_slice(data)?;
        let scenario: Self = serde_json::from_value(Value::Object(fields))?;
        if scenario.id.trim().is_empty() {
            return Err(ScenarioError::NoId);
        }
        if scenario.steps.is_empty() {
            return Err(ScenarioError::NoSteps);
        }
        let too_often = |step: &&Step| step.repeat.is_some_and(|times| times > MAX_REPEAT);
        if let Some(step) = scenario.steps.iter().find(too_often) {
            return Err(ScenarioError::TooOften(step.id.clone()));
        }
        Ok(scenario)
    }

    /// Reads a scenario file.
    ///
    /// # Errors
    ///
    /// As [`parse`](Self::parse), or when the file cannot be read.
    pub fn load(path: &Path) -> Result<Self, ScenarioError> {
        let mut data = Vec::new();
        let file = std::fs::File::open(path)?;
        file.take(MAX_SCENARIO_BYTES + 1).read_to_end(&mut data)?;
        if u64::try_from(data.len()).map_or(true, |size| size > MAX_SCENARIO_BYTES) {
            return Err(ScenarioError::TooLarge);
        }
        Self::parse(&data)
    }

    /// How long the whole run may take.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        let set = self.timeout_ms.filter(|ms| *ms > 0);
        Duration::from_millis(set.unwrap_or(DEFAULT_TIMEOUT_MS))
    }

    /// The capabilities it needs that are not among `have`.
    #[must_use]
    pub fn missing(&self, have: &[&str]) -> Vec<&str> {
        let required = self.requires.iter().map(String::as_str);
        required.filter(|name| !have.contains(name)).collect()
    }
}

/// What to call a scenario that could not be read: its file, without the
/// extension.
pub(super) fn id_from_path(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}
