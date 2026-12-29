// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a driver reports.

use serde::Serialize;
use serde_json::Value;

use super::LANGUAGE;

/// What this driver can do:
///
/// - `hijack.rest`, `sessions.rest`: the client library's calls for leases and
///   for sessions;
/// - `http.raw`: `http_get` and `http_post`;
/// - `auth.dev_token`: `serve` issues a token to present;
/// - `status.observed`: the status under a library call is recorded;
/// - `fanout.rest.strict`: the served fan-out routes refuse dormant members.
pub const CAPABILITIES: [&str; 6] = [
    "hijack.rest",
    "sessions.rest",
    "http.raw",
    "auth.dev_token",
    "status.observed",
    "fanout.rest.strict",
];

/// Recorded for a body that is not JSON: that nobody can read it is the same
/// observation in every language, and its bytes are not.
pub const NON_JSON_BODY: &str = "<non-json>";

/// What came of doing a step once.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepFields {
    /// The HTTP status, if there was an answer.
    pub status: Option<u16>,
    /// Whether it went well: for a call of the client library, what the
    /// library says.
    pub ok: bool,
    /// The body, or [`NON_JSON_BODY`].
    pub body: Value,
    /// Why there was no answer. A refusal is one.
    pub error: Option<String>,
}

impl StepFields {
    /// An answer.
    pub(super) fn answered(status: u16, ok: bool, raw: &[u8]) -> Self {
        // The whole body or nothing: `404 page not found` is not the number 404.
        let body = serde_json::from_slice(raw);
        Self {
            status: Some(status),
            ok,
            body: body.unwrap_or_else(|_| NON_JSON_BODY.into()),
            error: None,
        }
    }

    /// No answer.
    pub(super) fn failed(error: impl Into<String>) -> Self {
        Self {
            status: None,
            ok: false,
            body: Value::Null,
            error: Some(error.into()),
        }
    }

    /// The field called `name`, if there is such a field.
    pub(super) fn field(&self, name: &str) -> Option<Value> {
        match name {
            "status" => Some(self.status.into()),
            "ok" => Some(self.ok.into()),
            "body" => Some(self.body.clone()),
            "error" => Some(self.error.clone().into()),
            _ => None,
        }
    }
}

/// An observation and its name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepResult {
    /// The step's id, with the number of the time if it was repeated.
    pub id: String,
    /// What was observed.
    pub fields: StepFields,
}

/// How a run went, which is not whether the server did as it should.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// Every step was done.
    Completed,
    /// The scenario needs a capability this driver has not.
    Unsupported,
    /// The driver failed.
    Error,
}

/// The report of one run (`schema/result.schema.json`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScenarioResult {
    /// The scenario.
    pub scenario_id: String,
    /// This driver's language.
    pub language: &'static str,
    /// `client`.
    pub role: &'static str,
    /// How it went.
    pub status: RunStatus,
    /// What this driver can do.
    pub capabilities: [&'static str; 6],
    /// What was observed, in order.
    pub steps: Vec<StepResult>,
    /// Why the run did not complete.
    pub error: Option<String>,
}

impl ScenarioResult {
    pub(super) fn completed(scenario_id: impl Into<String>) -> Self {
        Self {
            scenario_id: scenario_id.into(),
            language: LANGUAGE,
            role: "client",
            status: RunStatus::Completed,
            capabilities: CAPABILITIES,
            steps: Vec::new(),
            error: None,
        }
    }

    pub(super) fn ended(self, status: RunStatus, error: impl Into<String>) -> Self {
        Self {
            status,
            error: Some(error.into()),
            ..self
        }
    }
}

/// The one line `serve` writes.
#[derive(Serialize)]
pub(super) struct Announcement<'a> {
    pub(super) role: &'static str,
    pub(super) language: &'static str,
    pub(super) base_url: &'a str,
    pub(super) token: &'a str,
    pub(super) capabilities: [&'static str; 6],
}
