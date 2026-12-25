// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a group is and what a dispatch reports.

use serde::Serialize;
use serde_json::{Map, Value};

/// Sessions that receive commands together.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FanOutGroup {
    /// Its id.
    pub group_id: String,
    /// A name for people to read.
    pub name: String,
    /// The members, in dispatch order.
    pub worker_ids: Vec<String>,
    /// Who made it. Set by the controller.
    pub created_by: String,
    /// When, in Unix seconds.
    pub created_at: f64,
    /// `sequential` visits one member after another; anything else is
    /// parallel, as in the reference.
    pub mode: String,
    /// Sequential mode: skip the rest once a member's output matches
    /// `error_pattern`.
    pub stop_on_first_error: bool,
    /// What an error looks like. Case-sensitive.
    pub error_pattern: Option<String>,
    /// Silence that ends a member's answer.
    pub quiesce_ms: i64,
    /// Longest wait for a member's answer.
    pub max_response_ms: i64,
    /// Similarity below which an answer is divergent.
    pub divergence_threshold: f64,
    /// Who else may use it.
    pub grants: Vec<String>,
}

impl FanOutGroup {
    /// A parallel group with the default timings and no grants.
    #[must_use]
    pub fn new(
        group_id: impl Into<String>,
        name: impl Into<String>,
        worker_ids: Vec<String>,
        created_at: f64,
    ) -> Self {
        Self {
            group_id: group_id.into(),
            name: name.into(),
            worker_ids,
            created_by: String::new(),
            created_at,
            mode: "parallel".to_owned(),
            stop_on_first_error: false,
            error_pattern: None,
            quiesce_ms: 500,
            max_response_ms: 10_000,
            divergence_threshold: 0.8,
            grants: Vec::new(),
        }
    }

    /// Whether `subject` made the group or was granted it.
    #[must_use]
    pub fn is_visible_to(&self, subject: &str) -> bool {
        self.created_by == subject || self.grants.iter().any(|g| g == subject)
    }

    pub(super) fn is_sequential(&self) -> bool {
        self.mode == "sequential"
    }
}

/// What became of the command at one member.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionFanOutResult {
    /// The member.
    pub worker_id: String,
    /// It took the command and finished answering.
    pub ok: bool,
    /// What it answered. Present on a failed member that was cut short.
    pub output_delta: Option<String>,
    /// How long the answer took.
    pub elapsed_ms: u64,
    /// Whether the answer differs from the majority's.
    pub divergent: bool,
}

impl SessionFanOutResult {
    pub(super) fn failed(worker_id: &str) -> Self {
        Self {
            worker_id: worker_id.to_owned(),
            ok: false,
            output_delta: None,
            elapsed_ms: 0,
            divergent: false,
        }
    }
}

/// What became of the command.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FanOutResult {
    /// The group it was sent to.
    pub group_id: String,
    /// Identifies this dispatch.
    pub send_id: String,
    /// The command.
    pub command: String,
    /// When it was sent, in Unix seconds.
    pub sent_at: f64,
    /// One entry per member.
    pub results: Vec<SessionFanOutResult>,
    /// Members whose answer differs from the majority's.
    pub divergent_sessions: Vec<String>,
    /// Members that did not take the command or did not finish answering.
    pub failed_sessions: Vec<String>,
    /// Why nothing was sent.
    pub error: Option<String>,
    /// The command waits for an approval.
    pub approval_required: bool,
    /// The request to approve.
    pub approval_id: Option<String>,
}

impl FanOutResult {
    /// The body of the send route, and of a `fanout_result` frame without its
    /// `type`.
    #[must_use]
    pub fn to_payload(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            // A struct with string keys always serialises to an object.
            _ => Map::new(),
        }
    }
}
