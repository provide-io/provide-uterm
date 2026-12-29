// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deciding about held commands over HTTP, with two people and in time.

#![cfg(test)]

mod hub_kit;
mod server_support;

use std::sync::Arc;

use async_trait::async_trait;
use hub_kit::{browser_as, principal, worker, Wire, WordGate};
use provide_uterm::fanout::{FanOutGroup, FanOutPolicyGate};
use provide_uterm::hub::{
    new_real_clock, BrowserConn, Clock as _, InputOutcome, ManualClock, PolicyAction,
    PolicyContext, PolicyDecision, PolicyGateError, PrincipalRef, Role, TermHub,
};
use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions, Principal};
use serde_json::{json, Value};
use server_support::{config, golden, token, Reply, TestServer};

/// Holds every fan-out command.
struct HoldAll;

#[async_trait]
impl FanOutPolicyGate for HoldAll {
    async fn intercept_fanout(
        &self,
        _: &str,
        _: &PolicyContext,
        _: &str,
    ) -> Result<PolicyDecision, PolicyGateError> {
        Ok(PolicyDecision::new(PolicyAction::Hold))
    }
}

/// A server where `alice` drives worker `w` under a gate that holds `sudo` and
/// denies `rm`.
struct Desk {
    server: TestServer,
    clock: Arc<ManualClock>,
    hub: TermHub,
    gate: Arc<WordGate>,
    ws: BrowserConn,
    seen: Arc<Wire>,
    wire: Arc<Wire>,
}

async fn desk() -> Desk {
    desk_of(None).await
}

/// [`desk`], where `alice` is of `tenant`.
async fn desk_of(tenant: Option<&str>) -> Desk {
    let mut config = config();
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let gate = WordGate::new(&[("sudo", PolicyAction::Hold), ("rm", PolicyAction::Deny)]);
    let judge = gate.clone();
    // Tokens are checked against this clock too, so it starts at the real time.
    let clock = Arc::new(ManualClock::new(new_real_clock().wall()));
    let core =
        ServerCore::new(&config, clock.clone(), |hub| hub.policy_gate = Some(judge)).unwrap();
    let hub = core.hub.clone();
    let registry = Arc::new(MemoryRegistry::new());
    let server = ServerBuilder::new(config, core, registry.clone())
        .fanout_gate(Arc::new(HoldAll))
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    let (conn, wire) = worker();
    hub.register_worker("w", &conn, false).await.unwrap();
    let mut alice = principal("alice", &["operator"]);
    if let PrincipalRef::Principal(alice) = &mut alice {
        alice.tenant_id = tenant.map(str::to_owned);
    }
    let (ws, seen) = browser_as(Some(alice));
    hub.register_browser("w", &ws, Role::Operator, false)
        .await
        .unwrap();
    hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
    Desk {
        server,
        clock,
        hub,
        gate,
        ws,
        seen,
        wire,
    }
}

impl Desk {
    async fn type_in(&self, data: &str) -> InputOutcome {
        let sent = self.hub.submit_browser_input("w", &self.ws, data);
        sent.await.unwrap()
    }

    async fn hold(&self, command: &str) -> String {
        assert_eq!(self.type_in(command).await, InputOutcome::Held);
        let pending = self.seen.of_type("approval_pending");
        let id = &pending.last().unwrap()["request_id"];
        id.as_str().unwrap().to_owned()
    }

    async fn decide(&self, id: &str, verb: &str, token: &str) -> Reply {
        let path = format!("/api/approvals/{id}/{verb}");
        self.server.send("POST", &path, token, None).await
    }

    fn admin(&self) -> &str {
        &self.server.tokens.admin
    }
}

fn detail(message: &str) -> Value {
    json!({"detail": message})
}

/// Go `TestApprovalListEndpoint` and `TestApprovalFlowApprove`.
#[tokio::test]
async fn a_held_command_is_listed_and_delivered_once() {
    let desk = desk().await;
    let id = desk.hold("sudo reboot\r").await;
    let listed = desk.server.get("/api/approvals", desk.admin()).await.json();
    let request = &listed[0];
    let fields: Vec<&String> = request.as_object().unwrap().keys().collect();
    assert_eq!(
        fields,
        [
            "id",
            "worker_id",
            "group_id",
            "is_fanout",
            "submitter_id",
            "submitter_tenant_id",
            "command",
            "status",
            "created_at",
            "expires_at"
        ]
    );
    assert_eq!(request["id"], json!(id));
    assert_eq!(request["submitter_id"], "alice");
    assert_eq!(request["submitter_tenant_id"], Value::Null);
    assert_eq!(request["command"], "sudo reboot\r");
    assert_eq!(request["status"], "pending");
    assert_eq!(
        (&request["group_id"], &request["is_fanout"]),
        (&Value::Null, &json!(false))
    );
    assert_eq!(desk.wire.raw().len(), 0);

    let (a, b) = tokio::join!(
        desk.decide(&id, "approve", desk.admin()),
        desk.decide(&id, "approve", desk.admin())
    );
    let mut replies = [(a.status, a.json()), (b.status, b.json())];
    replies.sort_by_key(|(status, _)| *status);
    assert_eq!(replies[0], (200, json!({"status": "approved"})));
    assert_eq!(replies[1], (400, detail("Approval request is not pending")));
    assert_eq!(desk.wire.data(), "sudo reboot\r");
    let listed = desk.server.get("/api/approvals", desk.admin()).await;
    assert_eq!(listed.json(), json!([]));
    desk.server.stop().await;
}

#[tokio::test]
async fn nobody_decides_about_their_own_command() {
    let desk = desk().await;
    let id = desk.hold("sudo reboot\r").await;
    let alice = token("alice", "admin", json!({}));
    for verb in ["approve", "reject"] {
        let reply = desk.decide(&id, verb, &alice).await;
        assert_eq!(reply.status, 403);
        assert_eq!(
            reply.json(),
            detail(&format!("Cannot {verb} your own command"))
        );
        let reply = desk.decide(&id, verb, &desk.server.tokens.operator).await;
        assert_eq!(reply.json(), detail("Admin role required"));
        let reply = desk.decide("nope", verb, desk.admin()).await;
        assert_eq!(reply.status, 404);
        assert_eq!(reply.json(), detail("Approval request not found"));
    }
    assert!(desk.hub.is_browser_parked(&desk.ws) && desk.wire.raw().is_empty());
    desk.server.stop().await;
}

/// The reference's corpus of who decides about whose command.
#[tokio::test]
async fn decisions_are_those_of_the_reference() {
    let corpus = golden("approvals");
    let cases = corpus["decisions"].as_array().unwrap();
    assert_eq!(cases.len(), 16);
    for case in cases {
        // Every command is alice's.
        assert_eq!(case["submitter"], "alice");
        let tenants = [&case["submitter_tenant"], &case["decider_tenant"]];
        let [of_alice, of_decider] = tenants.map(Value::as_str);
        let desk = desk_of(of_alice).await;
        // A session that is not described is left to an admin of the server.
        if of_alice.or(of_decider).is_some() {
            let server = &desk.server;
            server.add_session_of("acme", "w", None, "private");
        }
        let id = desk.hold("sudo reboot\r").await;
        let more = of_decider.map_or(json!({}), |tenant| json!({"tenant_id": tenant}));
        let decider = token(case["decider"].as_str().unwrap(), "admin", more);
        let verb = case["decision"].as_str().unwrap();
        let reply = desk.decide(&id, verb, &decider).await;
        assert_eq!(case["http_status"], reply.status, "{case}");
        assert_eq!(case["body"], reply.json(), "{case}");
        let after = desk.hub.approvals().get(&id).unwrap().status;
        assert_eq!(case["status_after"], after.as_str(), "{case}");
        desk.server.stop().await;
    }
}

#[tokio::test]
async fn a_rejection_is_told_with_its_reason() {
    let desk = desk().await;
    let id = desk.hold("sudo reboot\r").await;
    desk.type_in("ls\r").await;
    let reply = desk
        .decide(&id, "reject?reason=too%20risky", desk.admin())
        .await;
    // `reject?…` is the last path segment and the query.
    assert_eq!(
        (reply.status, reply.json()),
        (200, json!({"status": "rejected"}))
    );
    assert!(desk.seen.data().contains("Reason: too risky"));
    assert!(desk.wire.raw().is_empty(), "nor what was typed after it");
    assert!(!desk.hub.is_browser_parked(&desk.ws));
    let again = desk.decide(&id, "reject", desk.admin()).await;
    assert_eq!(again.json(), detail("Approval request is not pending"));
    desk.server.stop().await;
}

#[tokio::test]
async fn what_was_typed_while_waiting_meets_the_gate() {
    let desk = desk().await;
    let id = desk.hold("sudo a\r").await;
    desk.type_in("rm x\r").await;
    let reply = desk.decide(&id, "approve", desk.admin()).await;
    assert_eq!(
        reply.json(),
        json!({"status": "approved", "detail": "replay_blocked"})
    );
    assert_eq!(desk.wire.data(), "sudo a\r");
    let judged = desk.gate.judged();
    assert!(
        judged.iter().any(|data| data.contains("rm x")),
        "{judged:?}"
    );
    desk.server.stop().await;
}

#[tokio::test]
async fn an_approval_that_reaches_nobody_is_a_409() {
    let desk = desk().await;
    let id = desk.hold("sudo a\r").await;
    desk.hub.release_ws_hijack("w", &desk.ws).await.unwrap();
    let reply = desk.decide(&id, "approve", desk.admin()).await;
    assert_eq!(reply.status, 409);
    assert_eq!(
        reply.json(),
        detail("Approval delivery refused: invalid_owner")
    );
    desk.server.stop().await;
}

/// Not even before the sweep has come round, and the browser may type again.
#[tokio::test]
async fn an_expired_request_cannot_be_decided() {
    let desk = desk().await;
    for verb in ["approve", "reject"] {
        let id = desk.hold("sudo a\r").await;
        desk.type_in("ls\r").await;
        desk.clock.set_wall(desk.clock.wall() + 61.0);
        assert!(desk.hub.is_browser_parked(&desk.ws));
        let reply = desk.decide(&id, verb, desk.admin()).await;
        assert_eq!(reply.status, 400, "{}", reply.body);
        assert_eq!(reply.json(), detail("Approval request is not pending"));
        assert!(!desk.hub.is_browser_parked(&desk.ws));
    }
    assert_eq!(desk.wire.raw().len(), 0);
    desk.server.stop().await;
}

/// A fan-out hold belongs to the controller, not the hub.
#[tokio::test]
async fn a_fanout_command_is_decided_by_its_controller() {
    let desk = desk().await;
    desk.server.add_session("w", Some("root"), "public");
    let fanout = &desk.server.server.state().fanout;
    let members = vec!["w".to_owned()];
    fanout
        .create_group(FanOutGroup::new("g1", "fleet", members, 1.0), "/root")
        .unwrap();
    let root = Principal::new("root", [provide_uterm::serverauth::Role::Admin]);
    // The fan-out waits for the worker's quiet, not for this long.
    let send = || fanout.send("g1", "uptime\n", &root, Some(5), Some(50));
    let id = send().await.approval_id.unwrap();

    let listed = desk.server.get("/api/approvals", desk.admin()).await.json();
    assert_eq!(listed[0]["group_id"], "g1");
    assert_eq!(listed[0]["is_fanout"], true);
    let own = token("root", "admin", json!({}));
    assert_eq!(desk.decide(&id, "approve", &own).await.status, 403);
    desk.hub.release_ws_hijack("w", &desk.ws).await.unwrap();
    let reply = desk.decide(&id, "approve", desk.admin()).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.json()["status"], "approved");
    assert!(desk.wire.data().contains("uptime"));

    let id = send().await.approval_id.unwrap();
    let reply = desk.decide(&id, "reject", desk.admin()).await;
    assert_eq!(reply.json(), json!({"status": "rejected"}));
    let reply = desk.decide(&id, "approve", desk.admin()).await;
    assert_eq!(reply.status, 400);
    assert_eq!(desk.wire.data().matches("uptime").count(), 1);
    desk.server.stop().await;
}
