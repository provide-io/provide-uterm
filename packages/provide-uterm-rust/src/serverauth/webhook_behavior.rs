// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whether somebody types like a person, decided by an external service.
//! Reference `WebhookBehavioralAuditGate` in
//! `provide.uterm.server.bridge.hub.ext`.

use std::fmt;

use async_trait::async_trait;
use serde_json::json;

use super::outbound::WebhookError;
use super::route::Egress;
use super::webhook_policy::{decision, Oracle, NO_DECISION};
use crate::hub::{
    BehavioralAuditGate, BehavioralThresholds, ConnectionHeuristics, PolicyAction, PolicyContext,
    PolicyDecision, PolicyGateError, SharedClock,
};
use crate::serverconfig::Secret;

/// How long the service has to answer. The configuration has no say in it.
const TIMEOUT_S: f64 = 2.0;

/// Has a webhook judge how each browser types; one it denies is disconnected.
///
/// The answer is `{"action": "allow" | "deny" | "hold"}`, optionally with a
/// `reason`. A service that gives none, for whatever cause, denies, unless the
/// gate fails open. With a secret, an answer that is not signed denies in any
/// case.
pub struct WebhookBehavioralAuditGate {
    service: Oracle,
    fail_open: bool,
}

impl fmt::Debug for WebhookBehavioralAuditGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookBehavioralAuditGate")
            .field("fail_open", &self.fail_open)
            .finish_non_exhaustive()
    }
}

impl WebhookBehavioralAuditGate {
    /// A gate that asks the service at `url`. `egress` is the way there.
    #[must_use]
    pub fn new(
        url: impl Into<String>,
        secret: Option<Secret>,
        fail_open: bool,
        egress: Egress,
        clock: SharedClock,
    ) -> Self {
        Self {
            service: Oracle::new(url.into(), secret, TIMEOUT_S, egress, clock),
            fail_open,
        }
    }
}

#[async_trait]
impl BehavioralAuditGate for WebhookBehavioralAuditGate {
    async fn audit_connection(
        &self,
        heuristics: ConnectionHeuristics,
        context: &PolicyContext,
        thresholds: BehavioralThresholds,
    ) -> Result<PolicyDecision, PolicyGateError> {
        let question = json!({
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "heuristics": {
                "cps": heuristics.cps,
                "jitter": heuristics.jitter,
                "timestamp": heuristics.timestamp,
            },
            "thresholds": {
                "max_cps": thresholds.max_cps,
                "min_jitter": thresholds.min_jitter,
            },
            "metadata": context.metadata,
        });
        let answer = self.service.ask(&question).await;
        // The short form of the input policy is no answer here.
        let decided = answer.and_then(|answer| {
            let answer = answer.contains_key("action").then_some(answer);
            answer.as_ref().and_then(decision).ok_or(NO_DECISION)
        });
        Ok(decided.unwrap_or_else(|error| {
            super::warn(&format!("behavioral_audit_webhook_failed error={error}"));
            // Failing open is for a service that could not answer. An answer it
            // did not sign is somebody else's.
            let is_forged = matches!(error, WebhookError::Unsigned);
            PolicyDecision::new(if self.fail_open && !is_forged {
                PolicyAction::Allow
            } else {
                PolicyAction::Deny
            })
        }))
    }
}
