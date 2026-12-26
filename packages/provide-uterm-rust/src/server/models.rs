// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the routes and the session registry pass each other.

use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::hub::BrowserConn;
use crate::serverconfig::SessionDefinition;

/// What a hosted session's runtime reports as `lifecycle_state`. It is not the
/// control plane's vocabulary, which never reaches this field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionLifecycle {
    /// Never started, stopped again, or given up on after a failed start;
    /// `last_error` tells the last from the others.
    Stopped,
    /// Asked to start; the connector has not reported in.
    Starting,
    /// Up.
    Running,
    /// A run failed and another attempt is coming.
    Error,
}

impl SessionLifecycle {
    /// Every state, in the reference's order.
    pub const ALL: [Self; 4] = [Self::Stopped, Self::Starting, Self::Running, Self::Error];

    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Error => "error",
        }
    }

    /// The state spelled `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}

/// A session as every session endpoint returns it. Fields are in the
/// reference's order, and an absent one is `null`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionStatus {
    /// Its id.
    pub session_id: String,
    /// Its name.
    pub display_name: String,
    /// When it was made, in ISO 8601.
    pub created_at: String,
    /// What it connects to.
    pub connector_type: String,
    /// What its runtime is doing.
    pub lifecycle_state: SessionLifecycle,
    /// `open` or `hijack`.
    pub input_mode: String,
    /// Whether its worker is connected.
    pub connected: bool,
    /// Whether it starts with the server.
    pub auto_start: bool,
    /// Its labels.
    pub tags: Vec<String>,
    /// Whether it is recorded.
    pub recording_enabled: bool,
    /// Whether there is a recording to read.
    pub recording_available: bool,
    /// Whose it is.
    pub owner: Option<String>,
    /// The tenant it is of.
    pub tenant_id: Option<String>,
    /// Who may see it.
    pub visibility: String,
    /// When it stopped, in Unix seconds.
    pub stopped_at: Option<f64>,
    /// Why it stopped.
    pub last_error: Option<String>,
    /// Whether a stored setting waits for a restart.
    pub config_pending_restart: bool,
}

impl SessionStatus {
    /// Takes out whose it is, which is for the people of its tenant.
    pub(super) fn hide_owner(&mut self) {
        self.owner = None;
        self.tenant_id = None;
    }
}

/// A session's status beside the definition that decides who may see it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionListItem {
    /// What is sent.
    pub status: SessionStatus,
    /// What is authorized against.
    pub definition: Arc<SessionDefinition>,
}

/// What a session event long poll waits for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchParams {
    /// How long to wait, in milliseconds.
    pub timeout_ms: u64,
    /// The event types wanted; empty for all.
    pub event_types: Vec<String>,
    /// A pattern the event's text must match.
    pub pattern: Option<String>,
    /// How many events to return at most.
    pub max_events: usize,
    /// Who reads: the events are shown as the output policy lets them see them,
    /// and the pattern matches that. `None` hides nothing.
    pub reader: Option<BrowserConn>,
}

/// A note on a session's timeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionAnnotation {
    /// Its title.
    pub label: String,
    /// Its text.
    pub description: String,
    /// How bad.
    pub severity: String,
    /// Who made it.
    pub principal: String,
}

impl SessionAnnotation {
    /// The annotation as it is recorded and published. Its `source` is always
    /// `agent`.
    #[must_use]
    pub fn data(&self) -> Map<String, Value> {
        let data = json!({
            "label": self.label,
            "description": self.description,
            "severity": self.severity,
            "source": "agent",
            "principal": self.principal,
        });
        data.as_object().cloned().unwrap_or_default()
    }
}
