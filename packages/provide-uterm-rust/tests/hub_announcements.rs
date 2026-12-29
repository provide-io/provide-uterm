// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who is told that a command is held, and what of it (the reference's
//! `security_identity`: `approvals_shown`, `fanout_hold`, `fanout_outcomes`,
//! `typed_events`).

#![cfg(test)]

mod hub_kit;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hub_kit::*;
use provide_uterm::fanout::{
    FanOutAuthorizer, FanOutController, FanOutControllerConfig, FanOutGroup, FanOutPolicyGate,
};
use provide_uterm::hub::*;
use provide_uterm::serverauth::{
    AuthorizationProvider as _, LocalAuthorizationProvider, Principal as Caller, Role as CallerRole,
};
use serde_json::{json, Value};

/// Who is behind which browser, judged as the server judges them.
#[derive(Default)]
struct Callers(Mutex<Vec<(BrowserConn, Caller)>>);

#[async_trait]
impl RoleResolver for Callers {
    async fn resolve_role(
        &self,
        _: &BrowserConn,
        _: &str,
    ) -> Result<Option<String>, RoleResolveError> {
        Ok(None)
    }

    async fn can_decide(&self, ws: &BrowserConn, held: &ApprovalRequest) -> bool {
        let known = self.0.lock().unwrap().clone();
        let Some((_, caller)) = known.iter().find(|(conn, _)| conn == ws) else {
            return false;
        };
        let mut sessions = held.worker_ids.iter().chain([&held.worker_id]);
        let is_theirs = caller.tenant_id.is_none()
            || sessions.all(|id| id.starts_with("group:") || tenant(id) == caller.tenant_id);
        is_theirs && LocalAuthorizationProvider.is_admin(caller).await
    }
}

/// The tenant of a session, as the corpus has them.
fn tenant(session_id: &str) -> Option<String> {
    let golden = golden("security_identity");
    let tenant = &golden["approvals_shown"]["tenants"][session_id];
    tenant.as_str().map(str::to_owned)
}

const WHO: [&str; 6] = [
    "admin",
    "tenant_admin",
    "outsider",
    "session_admin",
    "operator",
    "viewer",
];

fn caller(who: &str) -> (Role, Caller) {
    match who {
        "admin" => (Role::Admin, Caller::new("alice", [CallerRole::Admin])),
        "tenant_admin" | "outsider" => {
            let is_ours = who == "tenant_admin";
            let role = if is_ours { Role::Admin } else { Role::Viewer };
            let mut admin = Caller::new("root", [CallerRole::Admin]);
            admin.tenant_id = Some(if is_ours { "acme" } else { "globex" }.to_owned());
            (role, admin)
        }
        "session_admin" => {
            let mut guest = Caller::new("guest", [CallerRole::Admin]);
            guest.admin_session_scope = Some("w1".to_owned());
            (Role::Admin, guest)
        }
        "operator" => (Role::Operator, Caller::new("carol", [CallerRole::Operator])),
        "viewer" => (Role::Viewer, Caller::new("dave", [CallerRole::Viewer])),
        other => panic!("nobody is {other}"),
    }
}

struct Hall {
    kit: Kit,
    callers: Arc<Callers>,
}

fn hall(configure: impl FnOnce(&mut TermHubConfig)) -> Hall {
    let callers = Arc::new(Callers::default());
    let resolver = callers.clone();
    let kit = kit_with(|config| {
        config.resolve_browser_role = Some(resolver);
        configure(config);
    });
    Hall { kit, callers }
}

impl Hall {
    async fn enter(&self, worker_id: &str, who: &str) -> (BrowserConn, Arc<Wire>) {
        let (ws, wire) = browser();
        wire.only_watches.store(who == "outsider", Ordering::SeqCst);
        let (role, caller) = caller(who);
        self.callers.0.lock().unwrap().push((ws.clone(), caller));
        let hub = &self.kit.hub;
        hub.register_browser(worker_id, &ws, role, false)
            .await
            .unwrap();
        (ws, wire)
    }

    /// One of each in a session.
    async fn crowd(&self, worker_id: &str) -> Vec<(&'static str, Arc<Wire>)> {
        let mut crowd = Vec::new();
        for who in WHO {
            crowd.push((who, self.enter(worker_id, who).await.1));
        }
        crowd
    }
}

/// What a browser was sent about approvals, as the corpora have it.
fn told(wire: &Wire) -> Value {
    let mut frames = wire.frames();
    frames.retain(|frame| kind(frame).starts_with("approval_"));
    for frame in &mut frames {
        frame.insert("request_id".to_owned(), "<id>".into());
        frame.remove("expires_at");
        frame.remove("ts");
    }
    json!(frames)
}

fn status(name: &Value) -> ApprovalStatus {
    match name.as_str().unwrap() {
        "pending" => ApprovalStatus::Pending,
        "rejected" => ApprovalStatus::Rejected,
        "timeout" => ApprovalStatus::Timeout,
        other => panic!("no status {other}"),
    }
}

fn held(row: &Value) -> ApprovalRequest {
    let text = |key: &str| row[key].as_str().unwrap().to_owned();
    let (id, worker_id) = (text("id"), text("worker_id"));
    let members = row["worker_ids"].as_array().unwrap().iter();
    let group_id = worker_id.strip_prefix("group:").map(str::to_owned);
    ApprovalRequest {
        command: format!("echo {id}\n"),
        id,
        submitter_id: "bob".to_owned(),
        submitter_tenant_id: None,
        status: status(&row["status"]),
        created_at: WALL,
        expires_at: WALL + 60.0,
        is_fanout: group_id.is_some(),
        group_id,
        worker_id,
        worker_ids: members.map(|id| id.as_str().unwrap().to_owned()).collect(),
        revision: 0,
        origin_browser: None,
        origin_generation: None,
    }
}

#[tokio::test]
async fn who_connects_later_is_shown_what_it_may_decide() {
    let golden = golden("security_identity");
    let golden = &golden["approvals_shown"];
    let rows = cases(golden, "later");
    assert_eq!(rows.len(), 6);
    for row in rows {
        let hall = hall(|_| {});
        let hub = &hall.kit.hub;
        for request in cases(golden, "held") {
            hub.approvals().add(held(request)).unwrap();
        }
        let who = row["who"].as_str().unwrap();
        let (ws, wire) = hall.enter("w1", who).await;
        assert_eq!(told(&wire), json!([]));
        hub.show_pending_approvals("w1", &ws, caller(who).0).await;
        let mut shown = wire.of_type("approval_pending");
        for frame in &mut shown {
            assert_eq!(frame.remove("expires_at"), Some(json!(WALL + 60.0)));
            frame.remove("ts");
        }
        assert_eq!(json!(shown), row["shown"], "{who}");
    }
}

/// What was decided while the one before it was sent is not shown any more.
#[tokio::test]
async fn what_is_decided_meanwhile_is_not_shown() {
    let hall = hall(|_| {});
    let hub = hall.kit.hub.clone();
    let golden = golden("security_identity");
    let rows = cases(&golden["approvals_shown"], "held");
    for name in ["own", "group"] {
        let row = rows.iter().find(|row| row["id"] == name).unwrap();
        hub.approvals().add(held(row)).unwrap();
    }
    let (ws, wire) = hall.enter("w1", "admin").await;
    let gate = wire.stall();
    let showing = {
        let (hub, ws) = (hub.clone(), ws.clone());
        blocked(async move { hub.show_pending_approvals("w1", &ws, Role::Admin).await }).await
    };
    let second = hub.approvals().get("group").unwrap();
    hub.approvals()
        .claim("group", second.revision, ApprovalStatus::Rejected)
        .unwrap();
    gate.add_permits(9);
    showing.await.unwrap();
    let shown = wire.of_type("approval_pending");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["request_id"], "own");
}

#[tokio::test]
async fn a_held_command_is_shown_whole_only_to_who_may_decide() {
    let golden = golden("security_identity");
    let golden = &golden["approvals_shown"]["typed"];
    let command = golden["command"].as_str().unwrap();
    let rows = cases(golden, "cases");
    assert_eq!(rows.len(), 6);
    let gate = WordGate::new(&[("login", PolicyAction::Hold)]);
    let hall = hall(|config| config.policy_gate = Some(gate));
    let hub = &hall.kit.hub;
    hall.kit.worker("w1").await;
    let crowd = hall.crowd("w1").await;
    let (typist, _) = hall.kit.browser("w1", Role::Admin).await;
    hub.try_acquire_ws_hijack("w1", &typist).await.unwrap();
    let outcome = hub.submit_browser_input("w1", &typist, command).await;
    assert_eq!(outcome.unwrap(), InputOutcome::Held);
    let id = hub.approvals().pending_approvals()[0].id.clone();
    let reason = golden["reason"].as_str();
    hub.resolve_approval(&id, false, reason, Some("alice"))
        .await
        .unwrap();
    for (who, wire) in crowd {
        let row = rows.iter().find(|row| row["who"] == who).unwrap();
        let shown = wire.of_type("approval_pending");
        let shown: Vec<_> = shown.iter().map(|frame| &frame["command"]).collect();
        assert_eq!(json!(shown), row["shown"], "{who}");
        assert_eq!(wire.data(), row["terminal"], "{who}");
        let told = usize::from(who != "outsider");
        assert_eq!(wire.of_type("approval_resolved").len(), told, "{who}");
    }
}

struct Rules(Vec<String>);

#[async_trait]
impl FanOutAuthorizer for Rules {
    async fn is_global_admin(&self, _: &Caller) -> bool {
        true
    }

    async fn can_type_in(&self, _: &Caller, worker_id: &str) -> bool {
        !self.0.iter().any(|id| id == worker_id)
    }
}

struct Verdict(Mutex<PolicyDecision>);

#[async_trait]
impl FanOutPolicyGate for Verdict {
    async fn intercept_fanout(
        &self,
        _: &str,
        _: &PolicyContext,
        _: &str,
    ) -> Result<PolicyDecision, PolicyGateError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

/// A group of `w1`, `w2` and the ones that alice may not read, whose policy
/// holds everything.
async fn fleet(row: &Value) -> (Hall, FanOutController, Arc<Verdict>) {
    let hall = hall(|_| {});
    let hub = &hall.kit.hub;
    let secret = row["unreadable"].as_array().unwrap().iter();
    let secret: Vec<_> = secret.map(|id| id.as_str().unwrap().to_owned()).collect();
    let mut members = vec!["w1".to_owned(), "w2".to_owned()];
    members.extend(secret.clone());
    for id in &members {
        hall.kit.worker(id).await;
    }
    let verdict = Arc::new(Verdict(Mutex::new(PolicyDecision::new(PolicyAction::Hold))));
    let config = FanOutControllerConfig {
        authorizer: Some(Arc::new(Rules(secret))),
        policy_gate: Some(verdict.clone()),
        clock: hall.kit.clock.clone(),
        ..FanOutControllerConfig::default()
    };
    let controller = FanOutController::new(Arc::new(hub.clone()), config);
    let group = FanOutGroup::new("g1", "fleet", members, WALL);
    controller.create_group(group, "/alice").unwrap();
    (hall, controller, verdict)
}

async fn hold(controller: &FanOutController, row: &Value) -> String {
    let alice = Caller::new("alice", [CallerRole::Admin]);
    let command = row["command"].as_str().unwrap();
    let held = controller.send("g1", command, &alice, Some(1), Some(200));
    held.await.approval_id.unwrap()
}

/// The events of a type a session has, without the id.
fn events(hall: &Hall, worker_id: &str, wanted: &str, id: &str) -> Vec<Value> {
    let mut found = Vec::new();
    for event in hall.kit.hub.get_recent_events(worker_id, 10) {
        if event["type"] == wanted {
            let mut data = event["data"].clone();
            let request = data.as_object_mut().unwrap().remove("request_id");
            assert_eq!(request, Some(json!(id)));
            found.push(json!({"type": wanted, "data": data}));
        }
    }
    found
}

#[tokio::test]
async fn a_held_fan_out_is_an_event_without_its_secrets() {
    let golden = golden("security_identity");
    let rows = cases(&golden, "fanout_hold");
    assert_eq!(rows.len(), 3);
    for row in rows {
        let (hall, controller, _) = fleet(row).await;
        let id = hold(&controller, row).await;
        for (worker_id, want) in row["events"].as_object().unwrap() {
            let found = events(&hall, worker_id, "terminal.fanout.hold", &id);
            assert_eq!(json!(found), *want, "{worker_id}");
        }
    }
}

#[tokio::test]
async fn what_becomes_of_a_held_fan_out_is_told_where_it_would_type() {
    let golden = golden("security_identity");
    let rows = cases(&golden, "fanout_outcomes");
    assert_eq!(rows.len(), 4);
    for row in rows {
        let (hall, controller, verdict) = fleet(row).await;
        let sessions = row["approvals"].as_object().unwrap();
        let mut crowds = Vec::new();
        for id in sessions.keys() {
            crowds.push((id.as_str(), hall.crowd(id).await));
        }
        let id = hold(&controller, row).await;
        let decision = row["decision"].as_str().unwrap();
        if decision == "expire" {
            hall.kit.clock.set_wall(WALL + 301.0);
            hall.kit.hub.cleanup_expired_approvals().await;
        } else {
            let mut now = PolicyDecision::new(match row["now"]["action"].as_str().unwrap() {
                "allow" => PolicyAction::Allow,
                "deny" => PolicyAction::Deny,
                _ => PolicyAction::Hold,
            });
            now.reason = row["now"]["reason"].as_str().map(str::to_owned);
            *verdict.0.lock().unwrap() = now;
            let approve = decision == "approve";
            let decided = controller.resolve_approval(&id, approve, "bob").await;
            decided.unwrap();
        }
        for (worker_id, crowd) in crowds {
            let want = &sessions[worker_id];
            for (who, wire) in crowd {
                assert_eq!(told(&wire), want[who], "{decision} {worker_id} {who}");
            }
            let mut found = events(&hall, worker_id, "approval_resolved", &id);
            for event in &mut found {
                event["data"]["request_id"] = "<id>".into();
            }
            assert_eq!(json!(found), want["events"], "{decision} {worker_id}");
        }
    }
}

#[tokio::test]
async fn what_a_browser_types_is_an_event_without_its_secrets() {
    let golden = golden("security_identity");
    let rows = cases(&golden, "typed_events");
    assert_eq!(rows.len(), 4);
    for row in rows {
        let kit = kit();
        kit.worker("w1").await;
        let (ws, _) = kit.browser("w1", Role::Admin).await;
        kit.hub.try_acquire_ws_hijack("w1", &ws).await.unwrap();
        let keys = row["keys"].as_str().unwrap();
        let sent = kit.hub.submit_browser_input("w1", &ws, keys).await;
        assert_eq!(sent.unwrap(), InputOutcome::Sent);
        let events = kit.hub.get_recent_events("w1", 10);
        let event = events.iter().find(|event| event["type"] == "input_send");
        assert_eq!(event.unwrap()["data"]["keys"], row["input_send"]);
    }
}
