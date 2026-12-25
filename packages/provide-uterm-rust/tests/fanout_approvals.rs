// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Held commands, on a real hub (Python `test_fanout_policy.py` and
//! `core_orchestration.resolve_approval`).

#![cfg(test)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use provide_uterm::controlchannel::{Chunk, Decoder, DecoderOptions};
use provide_uterm::fanout::{
    FanOutAuthorizer, FanOutController, FanOutControllerConfig, FanOutGroup, FanOutPolicyGate,
    FanOutResolution, FanOutResult, APPROVAL_TIMEOUT_S,
};
use provide_uterm::hub::{
    ApprovalStatus, ManualClock, PolicyAction, PolicyContext, PolicyDecision, PolicyGateError,
    SocketError, TermHub, TermHubConfig, WorkerConn, WorkerSocket,
};
use provide_uterm::serverauth::{Principal, Role};
use serde_json::json;

fn corpus() -> serde_json::Value {
    let corpus = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_identity_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(corpus).unwrap()).unwrap()
}

#[derive(Default)]
struct Rules {
    refuse_everyone: Mutex<bool>,
    unreadable: Mutex<HashSet<String>>,
}

#[async_trait]
impl FanOutAuthorizer for Rules {
    async fn is_global_admin(&self, principal: &Principal) -> bool {
        principal.roles.contains(&Role::Admin) && !*self.refuse_everyone.lock().unwrap()
    }

    async fn can_read_member(&self, _: &Principal, worker_id: &str) -> bool {
        !self.unreadable.lock().unwrap().contains(worker_id)
    }
}

struct Gate(
    Mutex<Result<PolicyDecision, PolicyGateError>>,
    Mutex<Vec<(String, PolicyContext)>>,
);

#[async_trait]
impl FanOutPolicyGate for Gate {
    async fn intercept_fanout(
        &self,
        command: &str,
        context: &PolicyContext,
        group_id: &str,
    ) -> Result<PolicyDecision, PolicyGateError> {
        assert_eq!(group_id, "g1");
        let call = (command.to_owned(), context.clone());
        self.1.lock().unwrap().push(call);
        self.0.lock().unwrap().clone()
    }
}

#[derive(Clone, Default)]
struct Worker(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl WorkerSocket for Worker {
    async fn send_text(&self, text: &str) -> Result<(), SocketError> {
        self.0.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

struct Rig {
    hub: TermHub,
    clock: Arc<ManualClock>,
    rules: Arc<Rules>,
    gate: Arc<Gate>,
    worker: Worker,
    controller: FanOutController,
}

/// Group `g1` has `w1`, which is connected, and `w2`, which is not.
async fn rig(decision: Result<PolicyDecision, PolicyGateError>) -> Rig {
    rig_of(decision, &["w1", "w2"]).await
}

async fn rig_of(decision: Result<PolicyDecision, PolicyGateError>, members: &[&str]) -> Rig {
    let clock = Arc::new(ManualClock::new(1000.0));
    let hub = TermHub::new(TermHubConfig {
        clock: Some(clock.clone()),
        ..TermHubConfig::default()
    })
    .unwrap();
    let worker = Worker::default();
    let conn = WorkerConn::new(worker.clone());
    hub.register_worker("w1", &conn, false).await.unwrap();
    let rules = Arc::new(Rules::default());
    let gate = Arc::new(Gate(Mutex::new(decision), Mutex::default()));
    let config = FanOutControllerConfig {
        authorizer: Some(rules.clone()),
        policy_gate: Some(gate.clone()),
        clock: clock.clone(),
        ..FanOutControllerConfig::default()
    };
    let controller = FanOutController::new(Arc::new(hub.clone()), config);
    let members = members.iter().map(|&id| id.to_owned()).collect();
    let group = FanOutGroup::new("g1", "fleet", members, 1000.0);
    controller.create_group(group, "alice").unwrap();
    Rig {
        hub,
        clock,
        rules,
        gate,
        worker,
        controller,
    }
}

impl Rig {
    async fn send(&self) -> FanOutResult {
        self.send_command("reboot\n").await
    }

    async fn send_command(&self, command: &str) -> FanOutResult {
        let alice = Principal::new("alice", [Role::Admin, Role::Viewer]);
        self.controller
            .send("g1", command, &alice, Some(5), Some(50))
            .await
    }

    /// What the worker was given to type.
    fn typed(&self) -> String {
        let mut decoder = Decoder::new(DecoderOptions::default());
        let sent = self.worker.0.lock().unwrap().concat();
        let chunks = decoder.feed(&sent).unwrap().into_iter();
        chunks
            .filter_map(|chunk| match chunk {
                Chunk::Data(data) => Some(data),
                Chunk::Control(_) => None,
            })
            .collect()
    }

    async fn resolve(&self, id: &str, approve: bool) -> Option<FanOutResolution> {
        self.controller.resolve_approval(id, approve, "bob").await
    }

    fn status(&self, id: &str) -> ApprovalStatus {
        self.hub.approvals().get(id).unwrap().status
    }

    /// How many inputs the worker got.
    fn inputs(&self) -> usize {
        let sent = self.worker.0.lock().unwrap();
        sent.iter().filter(|text| text.contains("reboot")).count()
    }
}

fn decision(action: PolicyAction) -> PolicyDecision {
    PolicyDecision::new(action)
}

#[tokio::test]
async fn the_gate_allows_denies_or_fails() {
    let rig_ = rig(Ok(decision(PolicyAction::Allow))).await;
    let result = rig_.send().await;
    assert_eq!((result.error, rig_.inputs()), (None, 1));
    let calls = rig_.gate.1.lock().unwrap().clone();
    let (command, context) = &calls[0];
    assert_eq!(command, "reboot\n");
    assert_eq!(context.worker_id, "group:g1");
    assert_eq!(context.client_id, "alice");
    assert_eq!(context.role.unwrap().as_str(), "admin");
    assert_eq!(context.action.as_deref(), Some("fanout_send"));
    let metadata = json!({"is_fanout": true, "group_id": "g1"});
    assert_eq!(json!(context.metadata), metadata);

    let mut with_reason = PolicyDecision::new(PolicyAction::Deny);
    with_reason.reason = Some("not on a Friday".to_owned());
    for (answer, want) in [
        (
            Ok(decision(PolicyAction::Deny)),
            "Command blocked by fan-out policy",
        ),
        (Ok(with_reason), "not on a Friday"),
        (
            Err(PolicyGateError("secret cause".to_owned())),
            "fan-out policy check failed",
        ),
    ] {
        let rig = rig(answer).await;
        let result = rig.send().await;
        assert_eq!(result.error.as_deref(), Some(want));
        assert!(!result.approval_required && result.results.is_empty());
        assert_eq!(rig.inputs(), 0);
    }
}

#[tokio::test]
async fn a_held_command_is_sent_once_when_approved() {
    let rig = rig(Ok(decision(PolicyAction::Hold))).await;
    let held = rig.send().await;
    let id = held.approval_id.clone().unwrap();
    assert!(held.approval_required && held.error.is_none() && held.results.is_empty());
    assert_eq!((&held.send_id, rig.inputs()), (&id, 0));
    let request = rig.hub.approvals().get(&id).unwrap();
    assert_eq!(request.worker_id, "group:g1");
    assert_eq!(request.submitter_id, "alice");
    assert_eq!(request.group_id.as_deref(), Some("g1"));
    assert!((request.expires_at - request.created_at - APPROVAL_TIMEOUT_S).abs() < 1e-9);

    // The hub leaves it alone.
    let hub = rig.hub.resolve_approval(&id, true, None, Some("bob")).await;
    assert!(hub.is_none());

    let (first, second) = tokio::join!(rig.resolve(&id, true), rig.resolve(&id, true));
    assert_ne!(first.is_some(), second.is_some());
    let done = first.or(second).unwrap();
    assert_eq!(done.status, ApprovalStatus::Approved);
    assert_eq!(done.detail.as_deref(), Some("fanout_partial_failure:w2"));
    assert_eq!(done.result.unwrap().command, "reboot\n");
    assert_eq!(rig.status(&id), ApprovalStatus::Approved);
    assert_eq!(rig.inputs(), 1);
    assert_eq!(rig.gate.1.lock().unwrap().len(), 2, "asked again");
}

/// The reference's corpus: each session the command would reach has the event,
/// and one the sender may not read does not.
#[tokio::test]
async fn a_held_command_is_an_event_of_the_sessions_it_would_reach() {
    let corpus = corpus();
    let case = &corpus["fanout_hold"];
    let events = case["events"].as_object().unwrap();
    assert_eq!(events.len(), 3);
    let members: Vec<&str> = events.keys().map(String::as_str).collect();
    let rig = rig_of(Ok(decision(PolicyAction::Hold)), &members).await;
    for id in &members {
        let conn = WorkerConn::new(Worker::default());
        rig.hub.register_worker(id, &conn, false).await.unwrap();
    }
    for id in case["unreadable"].as_array().unwrap() {
        let id = id.as_str().unwrap().to_owned();
        rig.rules.unreadable.lock().unwrap().insert(id);
    }
    let held = rig.send_command(case["command"].as_str().unwrap()).await;
    for id in members {
        let mut found = Vec::new();
        for event in rig.hub.get_recent_events(id, 10) {
            if event["type"] == "terminal.fanout.hold" {
                let mut data = event["data"].clone();
                let request = data.as_object_mut().unwrap().remove("request_id");
                assert_eq!(request, Some(json!(held.approval_id)));
                found.push(json!({"type": event["type"], "data": data}));
            }
        }
        assert_eq!(json!(found), events[id], "{id}");
    }
}

/// The policy may have changed its mind while the command waited.
#[tokio::test]
async fn an_approved_command_is_judged_again() {
    let no = PolicyGateError("secret cause".to_owned());
    for (now, want) in [
        (Ok(decision(PolicyAction::Allow)), None),
        (
            Ok(decision(PolicyAction::Deny)),
            Some("fanout_error:Command blocked by fan-out policy"),
        ),
        (Err(no), Some("fanout_error:fan-out policy check failed")),
    ] {
        let rig = rig(Ok(decision(PolicyAction::Hold))).await;
        let id = rig.send().await.approval_id.unwrap();
        *rig.gate.0.lock().unwrap() = now;
        let done = rig.resolve(&id, true).await.unwrap();
        if let Some(want) = want {
            assert_eq!(done.status, ApprovalStatus::Refused);
            assert_eq!(done.detail.as_deref(), Some(want));
        }
        assert_eq!(rig.inputs(), usize::from(want.is_none()));
    }
}

/// Only a deny stops an approved command, by the reference's corpus.
#[tokio::test]
async fn an_approved_command_is_released_as_the_reference_releases_it() {
    let corpus = corpus();
    let cases = corpus["fanout_release"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let rig = rig_of(Ok(decision(PolicyAction::Hold)), &["w1"]).await;
        let command = case["command"].as_str().unwrap();
        let id = rig.send_command(command).await.approval_id.unwrap();
        assert_eq!(rig.typed(), "");
        let mut now = decision(match case["now"]["action"].as_str().unwrap() {
            "allow" => PolicyAction::Allow,
            "hold" => PolicyAction::Hold,
            "deny" => PolicyAction::Deny,
            other => panic!("no action {other}"),
        });
        now.reason = case["now"]["reason"].as_str().map(str::to_owned);
        *rig.gate.0.lock().unwrap() = Ok(now);
        let done = rig.resolve(&id, true).await.unwrap();
        let is_delivered = done.status == ApprovalStatus::Approved;
        assert_eq!(case["delivered"], is_delivered, "{case}");
        assert_eq!(case["detail"], json!(done.detail), "{case}");
        assert_eq!(case["typed"], rig.typed(), "{case}");
    }
}

#[tokio::test]
async fn an_approved_command_is_authorized_again() {
    let hold = || Ok(decision(PolicyAction::Hold));
    let rig_ = rig(hold()).await;
    let id = rig_.send().await.approval_id.unwrap();
    *rig_.rules.refuse_everyone.lock().unwrap() = true;
    let done = rig_.resolve(&id, true).await.unwrap();
    assert_eq!(done.status, ApprovalStatus::Refused);
    let want = "fanout_error:global admin role required";
    assert_eq!(done.detail.as_deref(), Some(want));
    assert_eq!(rig_.status(&id), ApprovalStatus::Refused);

    let rig_ = rig(hold()).await;
    let id = rig_.send().await.approval_id.unwrap();
    let revoked = "w1".to_owned();
    rig_.rules.unreadable.lock().unwrap().insert(revoked);
    let done = rig_.resolve(&id, true).await.unwrap();
    let want = "fanout_delivery_failed:w2,w1";
    assert_eq!(done.detail.as_deref(), Some(want));
    assert_eq!(done.status, ApprovalStatus::Refused);
    assert_eq!(rig_.inputs(), 0);
}

#[tokio::test]
async fn rejected_expired_and_unknown_requests_send_nothing() {
    let rig = rig(Ok(decision(PolicyAction::Hold))).await;
    let id = rig.send().await.approval_id.unwrap();
    let done = rig.resolve(&id, false).await.unwrap();
    assert_eq!((done.status, done.detail), (ApprovalStatus::Rejected, None));
    assert_eq!(rig.status(&id), ApprovalStatus::Rejected);
    assert!(rig.resolve(&id, true).await.is_none());

    let id = rig.send().await.approval_id.unwrap();
    rig.clock.set_wall(1000.0 + APPROVAL_TIMEOUT_S + 1.0);
    assert!(rig.resolve(&id, true).await.is_none());
    rig.hub.cleanup_expired_approvals().await;
    assert_eq!(rig.status(&id), ApprovalStatus::Timeout);

    assert!(rig.resolve("no such request", true).await.is_none());
    assert_eq!(rig.inputs(), 0);
}
