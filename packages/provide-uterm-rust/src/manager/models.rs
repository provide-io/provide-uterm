// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agent and swarm status records.

use serde::Serialize;
use serde_json::{Map, Value};

/// Most seconds between two groups of a batch spawn.
const MAX_GROUP_DELAY_S: f64 = 86_400.0;
/// Seconds between groups when a batch does not say.
const DEFAULT_GROUP_DELAY_S: f64 = 12.0;
/// Longest name style or base accepted from a batch request.
const MAX_NAME_LEN: usize = 256;

/// A JSON object.
pub(super) type Object = Map<String, Value>;

/// Builds an [`Object`] from a `json!`-style body.
macro_rules! object {
    ($($body:tt)*) => {
        match serde_json::json!({ $($body)* }) {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        }
    };
}
pub(super) use object;

/// The game-agnostic status of one agent (Python `AgentStatusBase`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct AgentStatus {
    /// Identifier, unique within the fleet.
    pub agent_id: String,
    /// Terminal session the agent serves.
    pub session_id: Option<String>,
    /// Life-cycle state: `queued`, `running`, `completed`, `error`, ...
    pub state: String,
    /// Process id; `0` while queued.
    pub pid: Option<i64>,
    /// Config path the agent was started from.
    pub config: Option<String>,
    /// Unix time the process started.
    pub started_at: Option<f64>,
    /// Unix time the process stopped.
    pub stopped_at: Option<f64>,
    /// Unix time the agent finished its work.
    pub completed_at: Option<f64>,
    /// Unix time of the last heartbeat.
    pub last_update_time: f64,
    /// Last error.
    pub error_message: Option<String>,
    /// Kind of the last error.
    pub error_type: Option<String>,
    /// Unix time of the last error.
    pub error_timestamp: Option<f64>,
    /// Why the agent stopped.
    pub exit_reason: Option<String>,
    /// Last action the agent took.
    pub last_action: Option<String>,
    /// Unix time of the last action.
    pub last_action_time: Option<f64>,
    /// The worker's own timestamp on its last accepted report.
    pub status_reported_at: Option<f64>,
    /// Recent actions, newest last.
    pub recent_actions: Vec<Object>,
    /// Whether an operator holds the session.
    pub is_hijacked: bool,
    /// Who holds it.
    pub hijacked_by: Option<String>,
    /// Unix time it was taken.
    pub hijacked_at: Option<f64>,
    /// Whether the agent is paused.
    pub paused: bool,
    /// The agent this one replaced.
    pub respawned_from: Option<String>,
    /// Sequence number of the command awaiting the worker; `0` for none.
    pub pending_command_seq: i64,
    /// Kind of the pending command.
    pub pending_command_type: Option<String>,
    /// Arguments of the pending command.
    pub pending_command_payload: Object,
    /// The last commands queued for the worker.
    pub manager_command_history: Vec<Object>,

    /// Fields a worker reported that the model does not define. A key that
    /// names a model field is ignored on output.
    #[serde(skip)]
    pub extra: Object,
}

impl AgentStatus {
    /// A record with the model's defaults.
    #[must_use]
    pub fn new(agent_id: &str) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            state: "unknown".to_owned(),
            ..Self::default()
        }
    }

    /// A record waiting for its process to be started from `config`.
    pub(super) fn queued(agent_id: &str, config: &str) -> Self {
        Self {
            pid: Some(0),
            config: Some(config.to_owned()),
            state: "queued".to_owned(),
            ..Self::new(agent_id)
        }
    }

    /// Reads a record from a JSON object. A missing field, or one of the
    /// wrong type, takes the model's default; unknown keys go to
    /// [`Self::extra`].
    #[must_use]
    pub fn from_map(data: Object) -> Self {
        let mut agent = Self::new("");
        for (key, value) in data {
            match key.as_str() {
                "agent_id" => agent.agent_id = string(value).unwrap_or_default(),
                "session_id" => agent.session_id = string(value),
                "state" => {
                    if let Some(state) = string(value) {
                        agent.state = state;
                    }
                }
                "pid" => agent.pid = integer(&value),
                "config" => agent.config = string(value),
                "started_at" => agent.started_at = value.as_f64(),
                "stopped_at" => agent.stopped_at = value.as_f64(),
                "completed_at" => agent.completed_at = value.as_f64(),
                "last_update_time" => agent.last_update_time = as_float(Some(&value)),
                "error_message" => agent.error_message = string(value),
                "error_type" => agent.error_type = string(value),
                "error_timestamp" => agent.error_timestamp = value.as_f64(),
                "exit_reason" => agent.exit_reason = string(value),
                "last_action" => agent.last_action = string(value),
                "last_action_time" => agent.last_action_time = value.as_f64(),
                "status_reported_at" => agent.status_reported_at = value.as_f64(),
                "recent_actions" => agent.recent_actions = rows(value),
                "is_hijacked" => agent.is_hijacked = value.as_bool().unwrap_or(false),
                "hijacked_by" => agent.hijacked_by = string(value),
                "hijacked_at" => agent.hijacked_at = value.as_f64(),
                "paused" => agent.paused = value.as_bool().unwrap_or(false),
                "respawned_from" => agent.respawned_from = string(value),
                "pending_command_seq" => {
                    agent.pending_command_seq = integer(&value).unwrap_or(0);
                }
                "pending_command_type" => agent.pending_command_type = string(value),
                "pending_command_payload" => {
                    if let Value::Object(payload) = value {
                        agent.pending_command_payload = payload;
                    }
                }
                "manager_command_history" => agent.manager_command_history = rows(value),
                _ => {
                    agent.extra.insert(key, value);
                }
            }
        }
        agent
    }

    /// Every model field plus the extra ones.
    #[must_use]
    pub fn to_map(&self) -> Object {
        with_extra(self, &self.extra)
    }

    /// Whether the agent has a live process or is expected to report.
    pub(super) fn is_running(&self) -> bool {
        matches!(self.state.as_str(), "running" | "recovering" | "blocked")
    }

    /// Whether the agent counts towards the desired fleet size.
    pub(super) fn is_active(&self) -> bool {
        self.is_running() || self.state == "queued"
    }

    /// Whether the agent waits for this manager to start it. A worker may say
    /// that it is queued as well.
    pub(super) fn is_queued(&self) -> bool {
        self.state == "queued" && self.pid == Some(0)
    }

    /// Whether the agent has finished.
    pub(super) fn is_terminal(&self) -> bool {
        matches!(self.state.as_str(), "error" | "stopped" | "completed")
    }
}

/// A snapshot of the whole fleet (Python `SwarmStatus`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct SwarmStatus {
    /// Registered agents.
    pub total_agents: usize,
    /// Agents running, recovering or blocked.
    pub running: usize,
    /// Agents that finished.
    pub completed: usize,
    /// Agents failed, disconnected or blocked.
    pub errors: usize,
    /// Agents stopped.
    pub stopped: usize,
    /// Seconds since the manager started; `null` on the wire if not finite.
    pub uptime_seconds: f64,
    /// Path of the timeseries file.
    pub timeseries_file: Option<String>,
    /// Seconds between timeseries samples.
    pub timeseries_interval_seconds: u64,
    /// Samples written so far.
    pub timeseries_samples: u64,
    /// Whether the swarm is paused.
    pub swarm_paused: bool,
    /// Whether agents that went bust are stopped and replaced.
    pub bust_respawn: bool,
    /// Fleet size the supervisor maintains; `0` leaves it alone.
    pub desired_agents: usize,
    /// Every agent, by id.
    #[serde(serialize_with = "agent_rows")]
    pub agents: Vec<AgentStatus>,

    /// Aggregate fields a plugin adds.
    #[serde(skip)]
    pub extra: Object,
}

impl SwarmStatus {
    /// Every model field plus the extra ones.
    #[must_use]
    pub fn to_map(&self) -> Object {
        with_extra(self, &self.extra)
    }
}

fn agent_rows<S: serde::Serializer>(agents: &[AgentStatus], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(agents.iter().map(AgentStatus::to_map))
}

fn with_extra<T: Serialize>(record: &T, extra: &Object) -> Object {
    let mut map = match serde_json::to_value(record) {
        Ok(Value::Object(map)) => map,
        _ => Object::new(),
    };
    for (key, value) in extra {
        if !map.contains_key(key) {
            map.insert(key.clone(), value.clone());
        }
    }
    map
}

/// Why a batch spawn request was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InvalidBatch {
    /// A field has the wrong type.
    #[error("invalid request body")]
    Body,
    /// No config path was given.
    #[error("config_paths must not be empty")]
    NoPaths,
    /// The group size is zero or negative.
    #[error("group_size must be > 0")]
    GroupSize,
    /// The delay is negative.
    #[error("group_delay must be >= 0")]
    GroupDelay,
    /// The delay is longer than a day.
    #[error("group_delay must be <= 86400")]
    GroupDelayTooLong,
}

/// The body of `POST /swarm/spawn-batch`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnBatchRequest {
    /// Config of each agent to start.
    pub config_paths: Vec<String>,
    /// Agents started together.
    pub group_size: usize,
    /// Seconds between groups.
    pub group_delay: f64,
    /// Naming style handed to workers.
    pub name_style: String,
    /// Name base handed to workers.
    pub name_base: String,
}

impl SpawnBatchRequest {
    /// Reads and validates a request body. A `null` field takes its default.
    ///
    /// # Errors
    ///
    /// [`InvalidBatch`] naming the first problem.
    pub fn from_map(body: &Object) -> Result<Self, InvalidBatch> {
        let field = |name: &str| body.get(name).filter(|v| !v.is_null());
        let text = |name: &str, default: &str| match field(name) {
            None => Ok(default.to_owned()),
            Some(Value::String(s)) if s.len() <= MAX_NAME_LEN && !s.contains('\0') => Ok(s.clone()),
            Some(_) => Err(InvalidBatch::Body),
        };
        let config_paths = match field("config_paths") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|p| p.as_str().map(str::to_owned).ok_or(InvalidBatch::Body))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(InvalidBatch::Body),
        };
        let group_size = match field("group_size") {
            None => 1,
            Some(v) => integer(v).ok_or(InvalidBatch::Body)?,
        };
        let group_delay = match field("group_delay") {
            None => DEFAULT_GROUP_DELAY_S,
            Some(v) => v.as_f64().ok_or(InvalidBatch::Body)?,
        };
        let (name_style, name_base) = (text("name_style", "random")?, text("name_base", "")?);
        if config_paths.is_empty() {
            return Err(InvalidBatch::NoPaths);
        }
        if group_size <= 0 {
            return Err(InvalidBatch::GroupSize);
        }
        if group_delay < 0.0 {
            return Err(InvalidBatch::GroupDelay);
        }
        if group_delay > MAX_GROUP_DELAY_S {
            return Err(InvalidBatch::GroupDelayTooLong);
        }
        Ok(Self {
            config_paths,
            group_size: usize::try_from(group_size).unwrap_or(usize::MAX),
            group_delay,
            name_style,
            name_base,
        })
    }
}

/// A string value, or nothing for any other type.
pub(super) fn string(value: Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s),
        _ => None,
    }
}

/// An exact integer, however the number is spelled (`2`, `2.0`, `2e0`).
pub(super) fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let f = value.as_f64()?;
        (f.fract() == 0.0 && f.abs() < 9e18).then(|| truncate(f))
    })
}

/// A number truncated towards zero, or `0` for anything else.
pub(super) fn as_int(value: Option<&Value>) -> i64 {
    value.map_or(0, |v| {
        v.as_i64()
            .unwrap_or_else(|| truncate(v.as_f64().unwrap_or(0.0)))
    })
}

/// A number, or `0.0` for anything else.
pub(super) fn as_float(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

/// `f` truncated towards zero and clamped to `i64`.
#[allow(clippy::cast_possible_truncation)] // `as` saturates; that is the intent.
pub(super) fn truncate(f: f64) -> i64 {
    f as i64
}

/// The objects in a JSON array; other elements are dropped.
pub(super) fn rows(value: Value) -> Vec<Object> {
    match value {
        Value::Array(items) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}
