// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What may be typed, decided by an external policy engine. Reference
//! `WebhookPolicyGate` and `WebhookFanOutPolicyGate` in
//! `provide.uterm.server.bridge.hub.ext`.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::egress::{assert_webhook_target_allowed, Resolver};
use super::object;
use super::outbound::{signed_headers, timeout_from, HttpClient, WebhookError};
use crate::fanout::FanOutPolicyGate;
use crate::hub::{
    PolicyAction, PolicyContext, PolicyDecision, PolicyGate, PolicyGateError, Role, SharedClock,
    DEFAULT_APPROVAL_TIMEOUT_S,
};
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::redaction::{default_rules, StreamRedactor};
use crate::serverconfig::Secret;

const HTTP_OK: u16 = 200;

pub(super) const NO_DECISION: WebhookError =
    WebhookError::Response("the answer is no policy decision");

/// A service that is asked signed questions and answers with a JSON object,
/// signed as well if there is a secret.
pub(super) struct Oracle {
    url: String,
    secret: Option<Secret>,
    http: HttpClient,
    resolver: Arc<dyn Resolver>,
    clock: SharedClock,
}

impl Oracle {
    pub(super) fn new(
        url: String,
        secret: Option<Secret>,
        timeout_s: f64,
        resolver: Arc<dyn Resolver>,
        clock: SharedClock,
    ) -> Self {
        Self {
            url,
            secret,
            http: HttpClient::new(timeout_from(timeout_s), Some(Arc::clone(&resolver))),
            resolver,
            clock,
        }
    }

    pub(super) async fn ask(&self, question: &Value) -> Result<Map<String, Value>, WebhookError> {
        let body = dumps(question, &DumpsOptions::COMPACT).into_bytes();
        let headers = signed_headers(self.secret.as_ref(), &body, &self.clock)?;
        assert_webhook_target_allowed(&self.url, self.resolver.as_ref()).await?;
        let reply = self.http.post(&self.url, headers, body).await?;
        if reply.status != HTTP_OK {
            return Err(WebhookError::Status(reply.status));
        }
        reply.require_signature(self.secret.as_ref(), &self.clock)?;
        std::str::from_utf8(&reply.body)
            .ok()
            .and_then(|text| loads(text).ok())
            .and_then(object)
            .ok_or(NO_DECISION)
    }
}

/// Asks a webhook about input and about fan-out commands.
///
/// Whatever is not a clear yes is a no: a blocked address, a timeout, a status
/// other than 200, an answer that is unsigned although there is a secret, too
/// large or of the wrong form. The answer is `{"action": "allow" | "deny" | "hold"}`, optionally with `reason`,
/// `request_id` and `timeout_s`, or in short `{"allow": true}`, which only the
/// JSON `true` makes a yes. The reference takes the short form for input alone;
/// here both questions, which go to one address, may be answered alike.
///
/// Credentials are removed from the text before it is sent.
pub struct WebhookPolicyGate(Oracle);

impl fmt::Debug for WebhookPolicyGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookPolicyGate").finish_non_exhaustive()
    }
}

impl WebhookPolicyGate {
    /// A gate that waits for at most `timeout_s`. `resolver` finds the engine's
    /// address, and is asked again for each connection.
    #[must_use]
    pub fn new(
        url: impl Into<String>,
        secret: Option<Secret>,
        timeout_s: f64,
        resolver: Arc<dyn Resolver>,
        clock: SharedClock,
    ) -> Self {
        Self(Oracle::new(url.into(), secret, timeout_s, resolver, clock))
    }

    async fn decide(&self, question: &Value) -> PolicyDecision {
        let answer = self.0.ask(question).await;
        let decided = answer.and_then(|answer| decision(&answer).ok_or(NO_DECISION));
        decided.unwrap_or_else(|error| {
            super::warn(&format!("policy_webhook_failed error={error}"));
            PolicyDecision::new(PolicyAction::Deny)
        })
    }
}

/// Reads an answer. `None` when any part of it is not as described.
pub(super) fn decision(answer: &Map<String, Value>) -> Option<PolicyDecision> {
    let Some(action) = answer.get("action") else {
        let is_allowed = answer.get("allow") == Some(&Value::Bool(true));
        return Some(PolicyDecision::new(if is_allowed {
            PolicyAction::Allow
        } else {
            PolicyAction::Deny
        }));
    };
    let text = |name: &str| match answer.get(name) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(text)) => Some(Some(text.clone())),
        Some(_) => None,
    };
    Some(PolicyDecision {
        action: match action.as_str()? {
            "allow" => PolicyAction::Allow,
            "deny" => PolicyAction::Deny,
            "hold" => PolicyAction::Hold,
            _ => return None,
        },
        request_id: text("request_id")?,
        timeout_s: match answer.get("timeout_s") {
            None => DEFAULT_APPROVAL_TIMEOUT_S,
            Some(seconds) => seconds.as_i64()?,
        },
        reason: text("reason")?,
    })
}

/// `text` without the credentials the built-in rules know, or nothing of it if
/// they are not to be had.
fn redacted(text: &str) -> String {
    static REDACTOR: OnceLock<Option<StreamRedactor>> = OnceLock::new();
    let redactor = REDACTOR.get_or_init(|| StreamRedactor::new(&default_rules()).ok());
    redactor
        .as_ref()
        .map_or_else(|| "[REDACTED]".to_owned(), |redactor| redactor.redact(text))
}

#[async_trait]
impl PolicyGate for WebhookPolicyGate {
    async fn intercept_input(
        &self,
        data: &str,
        context: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        let question = json!({
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "role": context.role.map(Role::as_str),
            "action": context.action,
            "data": redacted(data),
            "metadata": context.metadata,
        });
        Ok(self.decide(&question).await)
    }
}

#[async_trait]
impl FanOutPolicyGate for WebhookPolicyGate {
    async fn intercept_fanout(
        &self,
        command: &str,
        context: &PolicyContext,
        group_id: &str,
    ) -> Result<PolicyDecision, PolicyGateError> {
        let question = json!({
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "role": context.role.map(Role::as_str),
            "command": redacted(command),
            "group_id": group_id,
            "metadata": context.metadata,
        });
        Ok(self.decide(&question).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_is_one() {
        for (answer, want) in [
            (json!({"allow": true}), Some(PolicyAction::Allow)),
            (json!({"allow": "true"}), Some(PolicyAction::Deny)),
            (json!({"allow": 1}), Some(PolicyAction::Deny)),
            (json!({}), Some(PolicyAction::Deny)),
            (json!({"action": "allow"}), Some(PolicyAction::Allow)),
            (json!({"action": "hold"}), Some(PolicyAction::Hold)),
            (
                json!({"action": "deny", "allow": true}),
                Some(PolicyAction::Deny),
            ),
            (json!({"action": "Allow"}), None),
            (json!({"action": null, "allow": true}), None),
            (json!({"action": "allow", "reason": 1}), None),
            (json!({"action": "hold", "timeout_s": "soon"}), None),
        ] {
            let read = decision(answer.as_object().unwrap());
            assert_eq!(read.map(|read| read.action), want, "{answer}");
        }
        let full = json!({"action": "hold", "request_id": "r", "timeout_s": 5, "reason": "why"});
        let read = decision(full.as_object().unwrap()).unwrap();
        assert_eq!(
            (read.request_id.as_deref(), read.timeout_s, read.reason),
            (Some("r"), 5, Some("why".to_owned()))
        );
    }
}
