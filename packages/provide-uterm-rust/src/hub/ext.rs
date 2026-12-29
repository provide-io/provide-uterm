// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Extension points: policy gates, identity, telemetry (Go `hub/ext.go`,
//! `hub/output_gate.go`; Python `bridge/hub/ext.py`).

use std::collections::BTreeSet;
use std::str::FromStr;

use async_trait::async_trait;
use serde_json::{Map, Value};

use super::approvals::ApprovalRequest;
use super::errors::{InvalidRole, PolicyGateError, RoleResolveError};
use super::socket::BrowserConn;
use crate::redaction::{default_rules, RedactionRule};

/// What a browser may do. Ordered by privilege.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Role {
    /// Watches.
    #[default]
    Viewer,
    /// Types into open sessions.
    Operator,
    /// Takes sessions over.
    Admin,
}

impl Role {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    /// Whether the role may type into a session in open input mode.
    #[must_use]
    pub fn can_type(self) -> bool {
        self >= Self::Operator
    }
}

impl FromStr for Role {
    type Err = InvalidRole;

    fn from_str(text: &str) -> Result<Self, InvalidRole> {
        match text {
            "viewer" => Ok(Self::Viewer),
            "operator" => Ok(Self::Operator),
            "admin" => Ok(Self::Admin),
            _ => Err(InvalidRole(text.to_owned())),
        }
    }
}

/// An authenticated subject.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Principal {
    /// Stable id.
    pub subject_id: String,
    /// The tenant within which that is a name.
    pub tenant_id: Option<String>,
    /// Roles granted by the identity layer.
    pub roles: BTreeSet<String>,
    /// Raw claims; read only when roles are not delegated, never forwarded.
    pub claims: Map<String, Value>,
}

/// What an identity layer attached to a connection.
#[derive(Debug, Clone, PartialEq)]
pub enum PrincipalRef {
    /// A full principal.
    Principal(Principal),
    /// Only a name: it identifies but grants no role.
    Name(String),
}

/// Resolves the principal behind a browser connection.
#[async_trait]
pub trait IdentityProvider: Send + Sync {
    /// The principal, or `None` when the connection is anonymous.
    ///
    /// # Errors
    /// When it cannot be determined; the operation asking then fails.
    async fn resolve_principal(
        &self,
        ws: &BrowserConn,
    ) -> Result<Option<PrincipalRef>, PolicyGateError>;
}

/// Decides the role of a connecting browser.
#[async_trait]
pub trait RoleResolver: Send + Sync {
    /// The role name; `None` or an unknown one means viewer.
    ///
    /// # Errors
    /// When the connection must be refused.
    async fn resolve_role(
        &self,
        ws: &BrowserConn,
        worker_id: &str,
    ) -> Result<Option<String>, RoleResolveError>;

    /// Whether whoever connected may decide about the held command. Everybody
    /// else is shown it without its secrets.
    async fn can_decide(&self, _ws: &BrowserConn, _held: &ApprovalRequest) -> bool {
        false
    }

    /// The tenant of the session at that worker.
    async fn session_tenant(&self, _worker_id: &str) -> Option<String> {
        None
    }
}

/// What a gate is told about the operation it judges.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PolicyContext {
    /// The worker concerned.
    pub worker_id: String,
    /// The subject, or `anonymous`.
    pub client_id: String,
    /// The subject's tenant; two people of one name may be of two.
    pub tenant_id: Option<String>,
    /// The tenant of the session at that worker.
    pub session_tenant_id: Option<String>,
    /// The browser's role, when known.
    pub role: Option<Role>,
    /// `input`, `output` or `behavioral_audit`.
    pub action: Option<String>,
    /// JSON-safe details: `principal` with `subject_id` and sorted `roles`.
    pub metadata: Map<String, Value>,
}

/// A gate's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyAction {
    /// Go ahead.
    Allow,
    /// Refuse.
    Deny,
    /// Wait for a human's approval.
    Hold,
}

/// Default seconds an approval may wait.
pub const DEFAULT_APPROVAL_TIMEOUT_S: i64 = 60;

/// A gate's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDecision {
    /// The answer.
    pub action: PolicyAction,
    /// Id for the approval request of a hold; minted when absent.
    pub request_id: Option<String>,
    /// Seconds an approval may wait.
    pub timeout_s: i64,
    /// Explanation for humans.
    pub reason: Option<String>,
}

impl PolicyDecision {
    /// A decision with the default timeout and no reason.
    #[must_use]
    pub fn new(action: PolicyAction) -> Self {
        Self {
            action,
            request_id: None,
            timeout_s: DEFAULT_APPROVAL_TIMEOUT_S,
            reason: None,
        }
    }

    /// The default allow.
    #[must_use]
    pub fn allow() -> Self {
        Self::new(PolicyAction::Allow)
    }
}

/// Judges browser input before it reaches a worker.
#[async_trait]
pub trait PolicyGate: Send + Sync {
    /// Judges one command.
    ///
    /// # Errors
    /// When no decision could be made; the input is then not forwarded.
    async fn intercept_input(
        &self,
        data: &str,
        context: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError>;
}

/// Chooses the redaction rules for a reader.
#[async_trait]
pub trait OutputPolicyGate: Send + Sync {
    /// The rules; empty means the reader sees everything.
    ///
    /// # Errors
    /// When no decision could be made; the output is then not sent.
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError>;
}

/// Redacts nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpOutputPolicyGate;

#[async_trait]
impl OutputPolicyGate for NoOpOutputPolicyGate {
    async fn get_redaction_rules(
        &self,
        _context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        Ok(Vec::new())
    }
}

/// Applies the built-in credential rules for every reader.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultRulesOutputPolicyGate;

#[async_trait]
impl OutputPolicyGate for DefaultRulesOutputPolicyGate {
    async fn get_redaction_rules(
        &self,
        _context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        Ok(default_rules())
    }
}

/// Typing behaviour of one connection.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ConnectionHeuristics {
    /// Input frames per second.
    pub cps: f64,
    /// Variance of the gaps between them.
    pub jitter: f64,
    /// Wall time of the observation.
    pub timestamp: f64,
}

/// Limits handed to the audit gate.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BehavioralThresholds {
    /// Fastest plausible typing.
    pub max_cps: Option<f64>,
    /// Smallest plausible jitter.
    pub min_jitter: Option<f64>,
}

/// Judges typing behaviour.
#[async_trait]
pub trait BehavioralAuditGate: Send + Sync {
    /// A deny closes the connection.
    ///
    /// # Errors
    /// When no decision could be made; the connection stays open.
    async fn audit_connection(
        &self,
        heuristics: ConnectionHeuristics,
        context: &PolicyContext,
        thresholds: BehavioralThresholds,
    ) -> Result<PolicyDecision, PolicyGateError>;
}

/// A lifecycle event for a fleet manager.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TelemetryEvent {
    /// Such as `hijack.acquired`.
    pub event_type: String,
    /// The worker concerned.
    pub worker_id: String,
    /// Who caused it, when known.
    pub principal: Option<String>,
    /// Their role, when known.
    pub role: Option<Role>,
    /// Details.
    pub metadata: Map<String, Value>,
    /// Wall time.
    pub timestamp: f64,
}

/// Receives lifecycle events.
#[async_trait]
pub trait TelemetrySink: Send + Sync {
    /// Takes one event. Failures never affect the operation reporting it.
    ///
    /// # Errors
    /// Ignored.
    async fn emit(&self, event: TelemetryEvent) -> Result<(), PolicyGateError>;
}
