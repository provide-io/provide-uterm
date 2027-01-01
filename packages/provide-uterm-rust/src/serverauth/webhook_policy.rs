// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What may be typed, decided by an external policy engine. Reference
//! `WebhookPolicyGate` and `WebhookFanOutPolicyGate` in
//! `provide.uterm.server.bridge.hub.ext`.

use std::fmt;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::object;
use super::outbound::{signed_headers, timeout_from, HttpClient, WebhookError};
use super::route::Egress;
use crate::fanout::FanOutPolicyGate;
use crate::hub::{
    PolicyAction, PolicyContext, PolicyDecision, PolicyGate, PolicyGateError, Role, SharedClock,
    DEFAULT_APPROVAL_TIMEOUT_S,
};
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::redaction::{default_rules, redact_credentials, RedactionRule, DEFAULT_REPLACEMENT};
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
    clock: SharedClock,
}

impl Oracle {
    pub(super) fn new(
        url: String,
        secret: Option<Secret>,
        timeout_s: f64,
        egress: Egress,
        clock: SharedClock,
    ) -> Self {
        Self {
            url,
            secret,
            http: HttpClient::new(timeout_from(timeout_s), egress),
            clock,
        }
    }

    pub(super) async fn ask(&self, question: &Value) -> Result<Map<String, Value>, WebhookError> {
        let body = dumps(question, &DumpsOptions::COMPACT).into_bytes();
        let headers = signed_headers(self.secret.as_ref(), &body, &self.clock)?;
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
    /// A gate that waits for at most `timeout_s`. `egress` is the way to the
    /// engine.
    #[must_use]
    pub fn new(
        url: impl Into<String>,
        secret: Option<Secret>,
        timeout_s: f64,
        egress: Egress,
        clock: SharedClock,
    ) -> Self {
        Self(Oracle::new(url.into(), secret, timeout_s, egress, clock))
    }

    async fn decide(&self, question: &Value) -> PolicyDecision {
        let answer = self.0.ask(question).await;
        let decided = answer.and_then(|answer| decision(&answer).ok_or(NO_DECISION));
        decided.unwrap_or_else(|_| {
            super::warn("policy_webhook_failed");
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
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "role": context.role.map(Role::as_str),
            "action": context.action,
            "data": redact_credentials(data),
            "metadata": context.metadata,
        });
        Ok(self.decide(&question).await)
    }
}

/// Only a portable, single-pass pattern subset crosses the network.
fn output_rules(answer: &Map<String, Value>) -> Option<Vec<RedactionRule>> {
    static PATTERN: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\A(?:[a-zA-Z0-9 _:@/=-]|\\[dws.]|\[0-9\]|\[A-Za-z0-9\])+\+?\z").ok()
    });
    let rules = answer.get("rules")?.as_array()?;
    if rules.len() > 32 {
        return None;
    }
    rules
        .iter()
        .map(|item| {
            let pattern = item.get("pattern")?.as_str()?;
            let replacement = match item.get("replacement") {
                None => DEFAULT_REPLACEMENT,
                Some(value) => value.as_str()?,
            };
            if pattern.len() > 256
                || !PATTERN.as_ref()?.is_match(pattern)
                || !(1..=64).contains(&replacement.len())
                || !replacement.bytes().all(|c| (32..=126).contains(&c))
            {
                return None;
            }
            Some(RedactionRule::new(pattern, replacement))
        })
        .collect()
}

#[async_trait]
impl crate::hub::OutputPolicyGate for WebhookPolicyGate {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let question = json!({
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "role": context.role.map(Role::as_str),
            "action": "get_redaction_rules",
            "metadata": context.metadata,
        });
        Ok(self
            .0
            .ask(&question)
            .await
            .ok()
            .as_ref()
            .and_then(output_rules)
            .unwrap_or_else(default_rules))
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
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "role": context.role.map(Role::as_str),
            "command": redact_credentials(command),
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
    fn output_policy_corpus() -> Result<(), Box<dyn std::error::Error>> {
        #[derive(serde::Deserialize)]
        struct Corpus {
            sample: String,
            default: String,
            answers: Vec<Case>,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            answer: Map<String, Value>,
            text: Option<String>,
        }
        let corpus = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/output_policy.json"
        ))?;
        let cases: Corpus = serde_json::from_str(&corpus)?;
        assert!(!cases.answers.is_empty());
        for case in cases.answers {
            let rules = output_rules(&case.answer).unwrap_or_else(default_rules);
            let redactor = crate::redaction::StreamRedactor::new(&rules)?;
            assert_eq!(
                redactor.redact(&cases.sample),
                case.text.as_deref().unwrap_or(&cases.default),
                "{:?}",
                case.answer
            );
        }
        Ok(())
    }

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
