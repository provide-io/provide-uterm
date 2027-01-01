// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What may be typed, decided by an external policy engine. Reference
//! `WebhookPolicyGate` and `WebhookFanOutPolicyGate` in
//! `provide.uterm.server.bridge.hub.ext`.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tokio::time::Instant;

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
        self.ask_encoded(dumps(question, &DumpsOptions::COMPACT).into_bytes())
            .await
    }

    async fn ask_encoded(&self, body: Vec<u8>) -> Result<Map<String, Value>, WebhookError> {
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
pub struct WebhookPolicyGate(Oracle, OutputMemo);

type RulesCell = Arc<OnceCell<(Instant, Vec<RedactionRule>)>>;

#[derive(Default)]
struct OutputMemo(Mutex<HashMap<[u8; 32], RulesCell>>);

impl OutputMemo {
    // A pending decision remains pinned, so another reader joins it. Cancellation
    // leaves an empty cell, which can either be retried or evicted.
    fn slot(&self, key: [u8; 32]) -> Option<RulesCell> {
        const LIMIT: usize = 256;
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cell) = answers.get(&key) {
            if cell.get().is_none_or(|(until, _)| Instant::now() < *until) {
                return Some(Arc::clone(cell));
            }
            answers.remove(&key);
        }
        if answers.len() >= LIMIT {
            let victim = answers
                .iter()
                .filter(|(_, cell)| cell.get().is_some() || Arc::strong_count(cell) == 1)
                .min_by_key(|(_, cell)| cell.get().map(|(until, _)| *until))
                .map(|(key, _)| *key)?;
            answers.remove(&victim);
        }
        Some(Arc::clone(answers.entry(key).or_default()))
    }

    async fn lookup<F>(&self, body: Vec<u8>, fetch: impl FnOnce(Vec<u8>) -> F) -> Vec<RedactionRule>
    where
        F: std::future::Future<Output = Vec<RedactionRule>>,
    {
        let Some(cell) = self.slot(Sha256::digest(&body).into()) else {
            return default_rules();
        };
        let (_, rules) = cell
            .get_or_init(|| async {
                let rules = fetch(body).await;
                (Instant::now() + Duration::from_secs(1), rules)
            })
            .await;
        rules.clone()
    }
}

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
        Self(
            Oracle::new(url.into(), secret, timeout_s, egress, clock),
            OutputMemo::default(),
        )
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
        let body = dumps(&question, &DumpsOptions::COMPACT).into_bytes();
        Ok(self
            .1
            .lookup(body, |body| async move {
                self.0
                    .ask_encoded(body)
                    .await
                    .ok()
                    .as_ref()
                    .and_then(output_rules)
                    .unwrap_or_else(default_rules)
            })
            .await)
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
    fn output_policy_rule_limits() {
        let parse = |count: usize, length: usize| {
            let rule = json!({"pattern":"a".repeat(length)});
            let map = Map::from_iter([("rules".to_owned(), Value::Array(vec![rule; count]))]);
            output_rules(&map)
        };
        assert_eq!(parse(32, 256).map(|rules| rules.len()), Some(32));
        assert!(parse(33, 1).is_none());
        assert!(parse(1, 257).is_none());
    }

    #[tokio::test]
    async fn output_policy_factory() -> Result<(), Box<dyn std::error::Error>> {
        use crate::serverauth::output_gate_from_config;
        use crate::serverconfig::{OutputPolicy, UtermServerConfig};
        let mut config = UtermServerConfig::default();
        let clock = crate::hub::new_real_clock();
        assert!(output_gate_from_config(&config, &clock).is_none());
        for policy in [OutputPolicy::Default, OutputPolicy::Webhook] {
            config.governance.output_policy = policy;
            // An absent webhook endpoint must give the default rules without IO.
            let gate = output_gate_from_config(&config, &clock).ok_or("missing gate")?;
            let rules = gate.get_redaction_rules(&PolicyContext::default()).await?;
            assert_eq!(rules, default_rules());
            assert_ne!(rules, Vec::<RedactionRule>::new());
        }
        Ok(())
    }

    #[test]
    fn output_policy_memo_pins_pending_readers() -> Result<(), Box<dyn std::error::Error>> {
        let memo = OutputMemo::default();
        let mut held = Vec::new();
        for k in 0..=255u8 {
            held.push(memo.slot([k; 32]).ok_or("early eviction")?);
        }
        let key = Sha256::digest(b"next").into();
        assert!(memo.slot(key).is_none());
        held.pop();
        let resolved = memo
            .slot(key)
            .ok_or("unreferenced cell should be replaceable")?;
        resolved
            .set((Instant::now() + Duration::from_secs(60), default_rules()))
            .map_err(|_| "cell already set")?;
        assert!(memo.slot([255; 32]).is_some());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn output_policy_memo() {
        let memo = OutputMemo::default();
        let calls = std::cell::Cell::new(0);
        let fetch = |_: Vec<u8>| async {
            calls.set(calls.get() + 1);
            tokio::task::yield_now().await;
            default_rules()
        };
        let (a, b) = tokio::join!(memo.lookup(vec![1], fetch), memo.lookup(vec![1], fetch));
        assert_eq!(a, b);
        assert_eq!(calls.get(), 1);
        assert_eq!(memo.lookup(vec![1], fetch).await, a);
        assert_eq!(calls.get(), 1);
        assert_eq!(memo.lookup(vec![2], fetch).await, a);
        assert_eq!(calls.get(), 2);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(memo.lookup(vec![1], fetch).await, a);
        assert_eq!(calls.get(), 3);
        for key in 0_u16..300 {
            let _ = memo.slot(Sha256::digest(key.to_be_bytes()).into());
        }
        assert_eq!(
            memo.0.lock().unwrap_or_else(PoisonError::into_inner).len(),
            256
        );
    }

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
