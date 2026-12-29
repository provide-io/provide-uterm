// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The input policy holds for keys sent over REST as it does for a browser's.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use async_trait::async_trait;
use provide_uterm::hub::{
    ManualClock, PolicyAction, PolicyContext, PolicyDecision, PolicyGate, PolicyGateError,
    TermHubConfig,
};
use serde_json::{json, Value};
use server_support::{golden, token, Reply, TestServer};
use server_ws_kit::{browser, events, hub, worker, Guard, Peer, Setup};

/// A session `s` its admin has taken over, with a policy.
struct Taken {
    server: TestServer,
    worker: Peer,
    id: String,
}

impl Taken {
    async fn guarded() -> (Self, Arc<ManualClock>) {
        Self::with(|hub| hub.policy_gate = Some(Arc::new(Guard))).await
    }

    async fn with(
        change: impl FnOnce(&mut TermHubConfig) + Send + 'static,
    ) -> (Self, Arc<ManualClock>) {
        let (setup, clock) = Setup::new().hub(change).manual_clock();
        let server = setup.start().await;
        let worker = worker(&server, "s").await;
        let id = acquire(&server).await;
        (Self { server, worker, id }, clock)
    }

    async fn send(&self, keys: &str) -> Reply {
        let path = format!("/worker/s/hijack/{}/send", self.id);
        let body = json!({"keys": keys});
        let admin = &self.server.tokens.admin;
        self.server.send("POST", &path, admin, Some(&body)).await
    }

    /// What the worker was given to type since the last time.
    async fn typed(&mut self) -> Vec<String> {
        let marker = json!({"type": "input", "data": "<marker>", "ts": 0});
        let hub = hub(&self.server);
        let sent = hub.send_worker("s", marker.as_object().unwrap(), None);
        assert!(sent.await);
        let mut typed = Vec::new();
        loop {
            let data = self.worker.until("term").await["data"].clone();
            match data.as_str().unwrap() {
                "<marker>" => return typed,
                data => typed.push(data.to_owned()),
            }
        }
    }

    async fn decide(&self, verb: &str) -> Reply {
        let boss = token("boss", "admin", json!({}));
        let path = format!("/api/approvals/req-1/{verb}");
        self.server.send("POST", &path, &boss, None).await
    }
}

async fn acquire(server: &TestServer) -> String {
    let path = "/worker/s/hijack/acquire";
    let body = json!({"lease_s": 600});
    let reply = server.send("POST", path, &server.tokens.admin, Some(&body));
    let reply = reply.await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.json()["hijack_id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn what_the_policy_allows_is_typed() {
    let (mut taken, _) = Taken::guarded().await;
    let reply = taken.send("ls\r").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.json()["sent"], "ls\r");
    assert_eq!(taken.typed().await, ["ls\r"]);
    taken.server.stop().await;
}

#[tokio::test]
async fn what_the_policy_forbids_is_refused() {
    let (mut taken, _) = Taken::guarded().await;
    for keys in ["halt\r", "ls; halt\r", "ls\rhalt\r", "halt"] {
        let reply = taken.send(keys).await;
        assert_eq!(reply.status, 403, "{keys:?}: {}", reply.body);
        let error = reply.json()["error"].as_str().unwrap().to_owned();
        assert!(
            error.starts_with("Command part blocked by policy: "),
            "{error}"
        );
    }
    assert_eq!(taken.typed().await, Vec::<String>::new());
    let sent = events(&taken.server, "s");
    assert!(sent.iter().all(|(kind, _)| kind != "hijack_send"));
    taken.server.stop().await;
}

/// Neither half says what the whole does.
#[tokio::test]
async fn a_line_in_pieces_is_judged_whole() {
    let (mut taken, _) = Taken::guarded().await;
    let reply = taken.send("ha").await;
    assert_eq!(reply.status, 202, "{}", reply.body);
    let body = reply.json();
    assert_eq!(
        (&body["ok"], &body["status"]),
        (&json!(false), &json!("buffered"))
    );
    assert_eq!(taken.send("lt\r").await.status, 403);
    assert_eq!(taken.send("l").await.status, 202);
    let reply = taken.send("s\r").await;
    assert_eq!((reply.status, &reply.json()["sent"]), (200, &json!("ls\r")));
    assert_eq!(taken.typed().await, ["ls\r"]);
    taken.server.stop().await;
}

/// What one operator left half typed is not the next one's.
#[tokio::test]
async fn a_piece_ends_with_its_lease() {
    let (mut taken, _) = Taken::guarded().await;
    assert_eq!(taken.send("ha").await.status, 202);
    let path = format!("/worker/s/hijack/{}/release", taken.id);
    let admin = taken.server.tokens.admin.clone();
    assert_eq!(
        taken.server.send("POST", &path, &admin, None).await.status,
        200
    );
    taken.id = acquire(&taken.server).await;
    let reply = taken.send("lt\r").await;
    assert_eq!(reply.json()["sent"], "lt\r", "{}", reply.body);
    assert_eq!(taken.typed().await, ["lt\r"]);
    taken.server.stop().await;
}

/// Sends what has to be approved and returns the answer.
async fn held(taken: &Taken) -> Value {
    let reply = taken.send("ls; rm x\r").await;
    assert_eq!(reply.status, 202, "{}", reply.body);
    let body = reply.json();
    assert_eq!(body["ok"], false);
    assert_eq!(body["status"], "approval_required");
    assert_eq!(body["request_id"], "req-1");
    body
}

#[tokio::test]
async fn what_has_to_be_approved_is_typed_once_it_is() {
    let (mut taken, _) = Taken::guarded().await;
    let (mut watcher, _) = browser(&taken.server, "s", &taken.server.tokens.viewer).await;
    let answer = held(&taken).await;
    let notice = watcher.until("approval_pending").await;
    assert_eq!(notice["request_id"], "req-1");
    assert_eq!(notice["expires_at"], answer["expires_at"]);
    assert!(!answer.to_string().contains("rm x"));

    // Nothing overtakes it.
    let reply = taken.send("ls\r").await;
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert_eq!(taken.typed().await, Vec::<String>::new());

    // Whoever sent it is not who approves it.
    let own = taken.server.send(
        "POST",
        "/api/approvals/req-1/approve",
        &taken.server.tokens.admin,
        None,
    );
    assert_eq!(own.await.status, 403);
    let reply = taken.decide("approve").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(taken.typed().await, ["ls; rm x\r"]);
    assert_eq!(taken.send("ls\r").await.status, 200);
    taken.server.stop().await;
}

#[tokio::test]
async fn a_rejected_line_is_never_typed() {
    let (mut taken, _) = Taken::guarded().await;
    held(&taken).await;
    assert_eq!(taken.decide("reject").await.status, 200);
    assert_eq!(taken.send("ls\r").await.status, 200);
    assert_eq!(taken.typed().await, ["ls\r"]);
    taken.server.stop().await;
}

#[tokio::test]
async fn nobody_waits_for_a_decision_that_came_too_late() {
    let (mut taken, clock) = Taken::guarded().await;
    let expires_at = held(&taken).await["expires_at"].as_f64().unwrap();
    clock.set_wall(expires_at + 1.0);
    hub(&taken.server).cleanup_expired_approvals().await;
    assert_eq!(taken.send("ls\r").await.status, 200);
    assert_eq!(taken.typed().await, ["ls\r"]);
    taken.server.stop().await;
}

/// An approval is for the lease it was asked under.
#[tokio::test]
async fn an_approval_ends_with_the_lease() {
    let (mut taken, _) = Taken::guarded().await;
    held(&taken).await;
    let path = format!("/worker/s/hijack/{}/release", taken.id);
    let admin = taken.server.tokens.admin.clone();
    assert_eq!(
        taken.server.send("POST", &path, &admin, None).await.status,
        200
    );
    taken.id = acquire(&taken.server).await;
    let reply = taken.decide("approve").await;
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert_eq!(taken.typed().await, Vec::<String>::new());
    assert_eq!(taken.send("ls\r").await.status, 200);
    taken.server.stop().await;
}

struct Broken;

#[async_trait]
impl PolicyGate for Broken {
    async fn intercept_input(
        &self,
        _: &str,
        _: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        Err(PolicyGateError("secret-host unreachable".to_owned()))
    }
}

#[tokio::test]
async fn without_an_answer_nothing_is_typed() {
    let (mut taken, _) = Taken::with(|hub| hub.policy_gate = Some(Arc::new(Broken))).await;
    let reply = taken.send("ls\r").await;
    assert_eq!(reply.status, 500, "{}", reply.body);
    assert!(!reply.body.contains("secret-host"));
    assert_eq!(taken.typed().await, Vec::<String>::new());
    taken.server.stop().await;
}

/// The policy is told who asks, as it is for a browser.
struct OnlyFor(&'static str);

#[async_trait]
impl PolicyGate for OnlyFor {
    async fn intercept_input(
        &self,
        _: &str,
        context: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        assert_eq!(context.worker_id, "s");
        assert_eq!(context.action.as_deref(), Some("input"));
        let action = if context.client_id == self.0 {
            PolicyAction::Allow
        } else {
            PolicyAction::Deny
        };
        Ok(PolicyDecision::new(action))
    }
}

#[tokio::test]
async fn the_policy_knows_who_types() {
    for (who, status) in [("admin1", 200), ("somebody", 403)] {
        let (taken, _) =
            Taken::with(move |hub| hub.policy_gate = Some(Arc::new(OnlyFor(who)))).await;
        assert_eq!(taken.send("ls\r").await.status, status, "{who}");
        taken.server.stop().await;
    }
}

/// The policy the reference's corpus was recorded with.
struct Recorded;

#[async_trait]
impl PolicyGate for Recorded {
    async fn intercept_input(
        &self,
        data: &str,
        _: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        Ok(PolicyDecision::new(if data.contains("rm") {
            PolicyAction::Deny
        } else if data.contains("sudo") {
            PolicyAction::Hold
        } else {
            PolicyAction::Allow
        }))
    }
}

#[tokio::test]
async fn keys_are_answered_as_the_reference_answers_them() {
    let corpus = golden("security_requests");
    let cases = corpus["hijack_send_policy"].as_array().unwrap();
    assert_eq!(cases.len(), 8);
    for case in cases {
        let (mut taken, _) = Taken::with(|hub| hub.policy_gate = Some(Arc::new(Recorded))).await;
        let mut typed = String::new();
        let mut pending = String::new();
        for step in case["steps"].as_array().unwrap() {
            let action = step["action"].as_str().unwrap();
            match action {
                "send" => {
                    let reply = taken.send(step["keys"].as_str().unwrap()).await;
                    assert_eq!(reply.status, step["status"], "{case}: {}", reply.body);
                    let answer = reply.json();
                    for (key, value) in step["answer"].as_object().unwrap() {
                        assert_eq!(answer[key], *value, "{case}: {answer}");
                    }
                    if let Some(id) = answer["request_id"].as_str() {
                        id.clone_into(&mut pending);
                    }
                }
                "retake" => {
                    let path = format!("/worker/s/hijack/{}/release", taken.id);
                    let admin = &taken.server.tokens.admin;
                    let released = taken.server.send("POST", &path, admin, None).await;
                    assert_eq!(released.status, 200);
                    taken.id = acquire(&taken.server).await;
                }
                decision => {
                    let boss = token("boss", "admin", json!({}));
                    let path = format!("/api/approvals/{pending}/{decision}");
                    let reply = taken.server.send("POST", &path, &boss, None).await;
                    assert_eq!(reply.status == 200, step["delivered"], "{case}");
                    if let Some(detail) = step["detail"].as_str() {
                        assert!(reply.body.contains(detail), "{case}: {}", reply.body);
                    }
                }
            }
            typed.extend(taken.typed().await);
            assert_eq!(typed, step["typed"], "{case}");
        }
        taken.server.stop().await;
    }
}

/// A line sent in pieces is kept, but not without end.
#[tokio::test]
async fn a_line_that_is_too_long_is_refused() {
    let (mut taken, _) = Taken::with(|hub| {
        hub.policy_gate = Some(Arc::new(Recorded));
        hub.max_input_chars = 1000;
        hub.max_buffer_chars = 1000;
    })
    .await;
    assert_eq!(taken.send(&"a".repeat(1000)).await.status, 202);
    let reply = taken.send("b").await;
    assert_eq!(
        (reply.status, reply.json()),
        (400, json!({"error": "Input too long."}))
    );
    // It is forgotten, so what comes next stands alone.
    assert_eq!(taken.send("ls\n").await.status, 200);
    assert_eq!(taken.typed().await, ["ls\n"]);
    taken.server.stop().await;
}
