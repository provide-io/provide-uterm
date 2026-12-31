// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The approval store, decisions about held commands, and gated input.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use serde_json::{json, Value};

const STATUSES: [ApprovalStatus; 6] = [
    ApprovalStatus::Pending,
    ApprovalStatus::Resolving,
    ApprovalStatus::Approved,
    ApprovalStatus::Rejected,
    ApprovalStatus::Refused,
    ApprovalStatus::Timeout,
];

fn status(name: &Value) -> ApprovalStatus {
    STATUSES.into_iter().find(|s| *name == s.as_str()).unwrap()
}

fn request(id: &str, expires_at: f64) -> ApprovalRequest {
    ApprovalRequest {
        id: id.to_owned(),
        worker_id: "w".to_owned(),
        submitter_id: "alice".to_owned(),
        submitter_tenant_id: None,
        command: "ls".to_owned(),
        status: ApprovalStatus::Pending,
        created_at: 0.0,
        expires_at,
        group_id: None,
        is_fanout: false,
        worker_ids: Vec::new(),
        revision: 0,
        origin_browser: None,
        origin_generation: None,
    }
}

fn store_at(now: f64) -> (InMemoryApprovalStore, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(now));
    (InMemoryApprovalStore::new(clock.clone()), clock)
}

#[test]
fn cleanup_golden() {
    let golden = golden("approvals");
    let names: Vec<_> = STATUSES.iter().map(|s| s.as_str()).collect();
    assert_eq!(json!(names), golden["statuses"]);
    let now = golden["cleanup"]["now"].as_f64().unwrap();
    for case in cases(&golden["cleanup"], "outcomes") {
        let (store, _) = store_at(now);
        let initial = status(&case["initial_status"]);
        store
            .add(ApprovalRequest {
                status: initial,
                ..request("r", case["expires_at"].as_f64().unwrap())
            })
            .unwrap();
        let expired = store.cleanup_expired();
        let after = store.get("r").map(|r| r.status);
        assert_eq!(after.is_some(), case["present"], "{}", case["name"]);
        assert_eq!(
            after.map(ApprovalStatus::as_str),
            case["status"].as_str(),
            "{}",
            case["name"]
        );
        let newly = initial == ApprovalStatus::Pending && after == Some(ApprovalStatus::Timeout);
        assert_eq!(expired.len(), usize::from(newly));
    }
}

#[test]
fn decisions_golden() {
    let golden = golden("approvals");
    let (store, clock) = store_at(100.0);
    let revision = store.add(request("r0", 200.0)).unwrap();
    assert_eq!(
        store.add(request("r0", 200.0)),
        Err(ApprovalAddError::DuplicateId)
    );
    let want = &golden["two_phase"];
    let claimed = store
        .claim("r0", revision, ApprovalStatus::Resolving)
        .unwrap();
    assert_eq!(
        json!({"id": claimed.id, "status": claimed.status.as_str(), "revision": claimed.revision, "command": claimed.command}),
        want["claimed"]
    );
    assert!(store
        .claim("r0", revision, ApprovalStatus::Resolving)
        .is_none());
    assert!(store.claim("nope", 1, ApprovalStatus::Resolving).is_none());
    assert!(!store
        .finalize("r0", revision + 1, ApprovalStatus::Approved)
        .unwrap());
    assert!(!store.finalize("nope", 1, ApprovalStatus::Approved).unwrap());
    for bad in want["rejected_finalize_statuses"].as_array().unwrap() {
        let error = store
            .finalize("r0", revision, status(&bad["status"]))
            .unwrap_err();
        assert_eq!(error.to_string(), bad["message"]);
    }
    assert!(store
        .finalize("r0", revision, ApprovalStatus::Approved)
        .unwrap());
    assert!(!store
        .finalize("r0", revision, ApprovalStatus::Approved)
        .unwrap());
    assert_eq!(
        store.get("r0").unwrap().status.as_str(),
        want["status_after_finalize"]
    );
    let other = store.add(request("r1", 200.0)).unwrap();
    assert!(!store
        .finalize("r1", other, ApprovalStatus::Refused)
        .unwrap());
    assert_eq!(store.pending_approvals().len(), 1);

    // One that is late expires instead, and is announced once.
    let want = &golden["notify"];
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let log = Arc::clone(&seen);
    store.subscribe_expired(move |r| {
        log.lock()
            .unwrap()
            .push(json!({"id": "r0", "revision": 1, "status": r.status.as_str()}));
    });
    clock.set_wall(200.0);
    assert!(store.claim("r1", other, ApprovalStatus::Rejected).is_none());
    assert!(store.claim("r1", other, ApprovalStatus::Rejected).is_none());
    assert_eq!(
        json!(*seen.lock().unwrap()),
        want["notified_during_decision"]
    );
    assert_eq!(store.notify_expired().len(), 1);
    assert_eq!(
        json!(*seen.lock().unwrap()),
        want["notified_after_notify_expired"]
    );
    assert!(store.notify_expired().is_empty() && store.cleanup_expired().is_empty());
    assert_eq!(json!(*seen.lock().unwrap()), want["notified_after_cleanup"]);
    assert!(format!("{store:?}").starts_with("InMemory"));
}

#[test]
fn an_id_reused_after_pruning_is_another_request() {
    let (store, clock) = store_at(0.0);
    let old = store.add(request("r", 1.0)).unwrap();
    clock.set_wall(10_000.0);
    store.cleanup_expired();
    store.cleanup_expired();
    let new = store.add(request("r", 20_000.0)).unwrap();
    assert_ne!(old, new);
    assert!(store.claim("r", old, ApprovalStatus::Resolving).is_none());
    assert_eq!(store.get("r").unwrap().status, ApprovalStatus::Pending);
}

#[test]
fn the_store_is_bounded() {
    let (store, _) = store_at(0.0);
    for n in 0..MAX_APPROVAL_REQUESTS {
        store.add(request(&n.to_string(), 1.0)).unwrap();
    }
    assert_eq!(store.add(request("x", 1.0)), Err(ApprovalAddError::Full));
    let two = store.get("2").unwrap();
    store
        .claim("2", two.revision, ApprovalStatus::Rejected)
        .unwrap();
    store.add(request("x", 1.0)).unwrap();
    assert!(store.get("2").is_none() && store.get("0").is_some());
}

struct Desk {
    kit: Kit,
    gate: Arc<WordGate>,
    ws: BrowserConn,
    seen: Arc<Wire>,
    wire: Arc<Wire>,
}

/// A worker with one browser that holds the session, under a gate that holds
/// `sudo`, denies `rm` and allows the rest.
async fn desk_with(gate: WordGate) -> Desk {
    let gate = Arc::new(gate);
    let judge = gate.clone();
    let kit = kit_with(|c| c.policy_gate = Some(judge));
    let (_, wire) = kit.worker("w").await;
    let (ws, seen) = browser_as(Some(principal("alice", &["operator"])));
    kit.hub
        .register_browser("w", &ws, Role::Operator, false)
        .await
        .unwrap();
    kit.hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
    Desk {
        kit,
        gate,
        ws,
        seen,
        wire,
    }
}

async fn desk() -> Desk {
    desk_with(WordGate {
        words: vec![("sudo", PolicyAction::Hold), ("rm", PolicyAction::Deny)],
        ..WordGate::default()
    })
    .await
}

impl Desk {
    async fn type_in(&self, data: &str) -> InputOutcome {
        self.kit
            .hub
            .submit_browser_input("w", &self.ws, data)
            .await
            .unwrap()
    }

    /// Types a command that is held, returning the request id.
    async fn hold(&self, command: &str) -> String {
        assert_eq!(self.type_in(command).await, InputOutcome::Held);
        let pending = self.seen.of_type("approval_pending");
        pending.last().unwrap()["request_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn decide(&self, id: &str, approve: bool) -> Option<ApprovalResolution> {
        self.kit
            .hub
            .resolve_approval(id, approve, None, Some("bob"))
            .await
    }

    fn resolved(&self) -> Vec<Value> {
        let frames = self.seen.of_type("approval_resolved");
        frames
            .iter()
            .map(|f| json!([f["outcome"], f["detail"]]))
            .collect()
    }

    fn status(&self, id: &str) -> ApprovalStatus {
        self.kit.hub.approvals().get(id).unwrap().status
    }
}

fn outcome(status: ApprovalStatus, detail: Option<&'static str>) -> ApprovalResolution {
    ApprovalResolution { status, detail }
}

#[tokio::test]
async fn ungated_input() {
    let kit = kit();
    assert!(kit.hub.is_no_op_policy_gate());
    let (_, wire) = kit.worker("w").await;
    let (ws, seen) = kit.browser("w", Role::Operator).await;
    let send = |data: String| {
        let (hub, ws) = (kit.hub.clone(), ws.clone());
        async move { hub.submit_browser_input("w", &ws, &data).await.unwrap() }
    };
    assert_eq!(send(String::new()).await, InputOutcome::Ignored);
    assert_eq!(send("x".into()).await, InputOutcome::InvalidOwner);
    kit.hub.set_input_mode("w", InputMode::Open).await.unwrap();
    seen.take();
    assert_eq!(send("k".repeat(200)).await, InputOutcome::Sent);
    let event = &kit.hub.get_recent_events("w", 1)[0];
    assert_eq!(
        (&event["type"], &event["data"]["owner"]),
        (&json!("input_send"), &json!("dashboard_ws"))
    );
    assert_eq!(event["data"]["keys"].as_str().unwrap().len(), 120);
    assert_eq!(send("k".repeat(10_001)).await, InputOutcome::Blocked);
    assert_eq!(seen.take()[0]["message"], "Input too long.");
    assert_eq!(wire.data().len(), 200);
    kit.hub.set_browser_role("w", &ws, Role::Viewer);
    assert_eq!(send("x".into()).await, InputOutcome::InvalidOwner);
    kit.hub.set_browser_role("w", &ws, Role::Admin);
    wire.die();
    assert_eq!(send("x".into()).await, InputOutcome::SendFailed);
    assert_eq!(seen.take()[0]["message"], "Worker connection lost.");
    let allowed = kit
        .hub
        .intercept_browser_input("w", &ws, "rm")
        .await
        .unwrap();
    assert_eq!(allowed, PolicyDecision::allow());
}

#[tokio::test]
async fn gated_input_is_judged_command_by_command() {
    let desk = desk().await;
    assert!(!desk.kit.hub.is_no_op_policy_gate());
    assert_eq!(desk.type_in("ec").await, InputOutcome::Buffered);
    assert_eq!(desk.type_in("ho a; r").await, InputOutcome::Buffered);
    assert_eq!(desk.wire.raw().len(), 0);
    assert_eq!(desk.type_in("m b\r").await, InputOutcome::Blocked);
    assert_eq!(desk.gate.judged(), ["ec", "echo a", "rm b"]);
    assert_eq!(
        desk.seen.take()[0]["message"],
        "Command part blocked by policy: rm b"
    );
    assert_eq!(
        desk.type_in("rm").await,
        InputOutcome::Blocked,
        "a paste without its line ending"
    );
    assert_eq!(desk.type_in("ls\r").await, InputOutcome::Sent);
    assert_eq!(desk.wire.data(), "ls\r");
    let (_, context) = desk.gate.seen.lock().unwrap()[0].clone();
    assert_eq!(
        (context.client_id.as_str(), context.action.as_deref()),
        ("alice", Some("input"))
    );

    desk.gate.broken.store(true, Ordering::SeqCst);
    assert!(desk
        .kit
        .hub
        .submit_browser_input("w", &desk.ws, "ls\r")
        .await
        .is_err());
    assert!(desk
        .kit
        .hub
        .intercept_browser_input("w", &desk.ws, "ls")
        .await
        .is_err());
    assert_eq!(desk.wire.data(), "ls\r");
}

#[tokio::test]
async fn an_approved_command_is_delivered_once() {
    let desk = desk().await;
    let id = desk.hold("echo x && sudo reboot\r").await;
    let pending = desk.kit.hub.approvals().pending_approvals();
    assert_eq!(
        (
            pending[0].command.as_str(),
            pending[0].submitter_id.as_str()
        ),
        ("echo x && sudo reboot\r", "alice")
    );
    assert_eq!(
        (pending[0].created_at, pending[0].expires_at),
        (WALL, WALL + 60.0)
    );
    assert!(desk.kit.hub.is_browser_parked(&desk.ws));
    assert_eq!(desk.wire.raw().len(), 0);
    let (a, b) = tokio::join!(desk.decide(&id, true), desk.decide(&id, true));
    assert_eq!([a, b].into_iter().flatten().count(), 1);
    assert_eq!(desk.wire.data(), "echo x && sudo reboot\r");
    assert!(!desk.kit.hub.is_browser_parked(&desk.ws));
    assert_eq!(desk.status(&id), ApprovalStatus::Approved);
    assert_eq!(desk.resolved(), [json!(["approved", null])]);
    let event = &desk.kit.hub.get_recent_events("w", 1)[0];
    assert_eq!(
        event["data"],
        json!({"request_id": id, "outcome": "approved", "detail": null})
    );
    assert_eq!(desk.decide(&id, false).await, None);
    assert_eq!(desk.decide("nope", true).await, None);
}

#[tokio::test]
async fn approval_logs_reviewer_presence_without_the_name() {
    // The telemetry sink is process-wide. Leave concurrent tests' logs alone.
    const CHILD: &str = "UTERM_TEST_APPROVAL_LOG_CHILD";
    const REVIEWER: &str = "example-reviewer";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("approval_logs_reviewer_presence_without_the_name")
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events");
    provide_telemetry::set_log_output(std::fs::File::create(&path).unwrap());
    provide_telemetry::configure_logging(provide_telemetry::LoggingConfig {
        level: "INFO".to_owned(),
        ..Default::default()
    });
    for reviewer in [None, Some(""), Some(REVIEWER)] {
        let desk = desk_with(WordGate {
            words: vec![("example", PolicyAction::Hold)],
            ..WordGate::default()
        })
        .await;
        let id = desk.hold("example\r").await;
        let result = desk
            .kit
            .hub
            .resolve_approval(&id, false, None, reviewer)
            .await;
        assert_eq!(result, Some(outcome(ApprovalStatus::Rejected, None)));
    }
    provide_telemetry::clear_log_output();
    let logs = std::fs::read_to_string(path).unwrap();
    assert!(!logs.contains(REVIEWER));
    let decisions: Vec<_> = logs
        .lines()
        .filter(|line| line.contains("approval_resolved"))
        .collect();
    assert_eq!(decisions.len(), 3);
    for (line, expected) in decisions.into_iter().zip([false, false, true]) {
        assert!(line.contains(&format!("resolved_by_user={expected}")));
    }
}

#[tokio::test]
async fn a_rejected_command_is_announced() {
    let desk = desk().await;
    let id = desk.hold("sudo reboot\r").await;
    assert_eq!(desk.type_in("typed ahead\r").await, InputOutcome::Buffered);
    let got = desk
        .kit
        .hub
        .resolve_approval(&id, false, Some("no"), None)
        .await;
    assert_eq!(got, Some(outcome(ApprovalStatus::Rejected, None)));
    assert_eq!(
        desk.seen.data(),
        "\r\u{1b}[31m[REJECTED] Command 'sudo reboot' blocked by Admin.\u{1b}[0m \u{1b}[33mReason: no\u{1b}[0m\r"
    );
    assert_eq!(desk.wire.raw().len(), 0);
    assert_eq!(desk.resolved(), [json!(["rejected", null])]);
    // What was typed after the rejected command is dropped with it.
    assert_eq!(desk.type_in("ls\r").await, InputOutcome::Sent);
    assert_eq!(desk.wire.data(), "ls\r");
}

/// Input typed while waiting follows the command, and is judged like any.
#[tokio::test]
async fn held_input_is_judged_when_replayed() {
    let desk = desk().await;
    let id = desk.hold("sudo a\r").await;
    assert_eq!(desk.type_in("ls\r").await, InputOutcome::Buffered);
    assert_eq!(
        desk.decide(&id, true).await,
        Some(outcome(ApprovalStatus::Approved, None))
    );
    assert_eq!(desk.wire.data(), "sudo a\rls\r");

    let id = desk.hold("sudo b\r").await;
    desk.type_in("rm x\r").await;
    assert_eq!(
        desk.decide(&id, true).await,
        Some(outcome(ApprovalStatus::Approved, Some("replay_blocked")))
    );
    assert_eq!(desk.wire.data(), "sudo a\rls\rsudo b\r");
    assert!(!desk.kit.hub.is_browser_parked(&desk.ws));

    let id = desk.hold("sudo c\r").await;
    desk.type_in("sudo d\r").await;
    assert_eq!(
        desk.decide(&id, true).await,
        Some(outcome(ApprovalStatus::Approved, Some("replay_pending")))
    );
    assert!(
        desk.kit.hub.is_browser_parked(&desk.ws),
        "for the next decision"
    );
    let next = desk.kit.hub.approvals().pending_approvals();
    assert_eq!(next[0].command, "sudo d\r");
    assert_eq!(
        desk.decide(&next[0].id, true).await,
        Some(outcome(ApprovalStatus::Approved, None))
    );
    assert!(desk.wire.data().ends_with("sudo c\rsudo d\r"));
}

/// Announcing a request found during a replay must not wait for the worker the
/// replay itself has reserved.
#[tokio::test]
async fn a_dead_browser_does_not_stall_a_replay() {
    let desk = desk().await;
    let id = desk.hold("sudo c\r").await;
    desk.type_in("sudo d\r").await;
    let (_, dead) = desk.kit.browser("w", Role::Viewer).await;
    dead.die();
    let started = std::time::Instant::now();
    assert_eq!(
        desk.decide(&id, true).await,
        Some(outcome(ApprovalStatus::Approved, Some("replay_pending")))
    );
    assert!(started.elapsed().as_secs() < 4);
    assert_eq!(desk.seen.of_type("approval_pending").len(), 2);
    assert_eq!(desk.kit.hub.browser_count("w"), 1);
}

#[tokio::test]
async fn an_approval_is_worthless_once_ownership_changed() {
    let desk = desk().await;
    let hub = &desk.kit.hub;
    let id = desk.hold("sudo a\r").await;
    desk.type_in("ls\r").await;
    // Even the same browser taking the session anew is another ownership.
    hub.release_ws_hijack("w", &desk.ws).await.unwrap();
    hub.try_acquire_ws_hijack("w", &desk.ws).await.unwrap();
    desk.wire.take();
    assert_eq!(
        desk.decide(&id, true).await,
        Some(outcome(ApprovalStatus::Refused, Some("invalid_owner")))
    );
    assert!(desk.wire.raw().is_empty() && !hub.is_browser_parked(&desk.ws));
    assert_eq!(desk.resolved(), [json!(["refused", "invalid_owner"])]);

    let id = desk.hold("sudo b\r").await;
    desk.wire.die();
    assert_eq!(
        desk.decide(&id, true).await,
        Some(outcome(ApprovalStatus::Refused, Some("no_worker")))
    );
    assert!(!hub.has_worker_socket("w"));
    assert_eq!(desk.status(&id), ApprovalStatus::Refused);
    hub.approvals().add(request("orphan", WALL + 1.0)).unwrap();
    assert_eq!(
        desk.decide("orphan", true).await,
        Some(outcome(ApprovalStatus::Refused, Some("invalid_owner")))
    );
}

#[tokio::test]
async fn fanout_requests_are_not_the_hubs() {
    let desk = desk().await;
    let fanout = ApprovalRequest {
        is_fanout: true,
        group_id: Some("g".into()),
        ..request("f", WALL + 1.0)
    };
    desk.kit.hub.approvals().add(fanout).unwrap();
    assert_eq!(desk.decide("f", true).await, None);
    assert_eq!(desk.status("f"), ApprovalStatus::Pending);
}

#[tokio::test]
async fn late_decisions_expire_the_request() {
    let desk = desk().await;
    let late = desk.hold("sudo a\r").await;
    desk.kit.clock.set_wall(WALL + 60.0);
    assert_eq!(desk.decide(&late, true).await, None);
    assert_eq!(desk.status(&late), ApprovalStatus::Timeout);
    assert!(!desk.kit.hub.is_browser_parked(&desk.ws));
    let swept = desk.hold("sudo b\r").await;
    desk.kit.hub.cleanup_expired_approvals().await;
    assert!(desk.kit.hub.is_browser_parked(&desk.ws));
    desk.kit.clock.set_wall(WALL + 121.0);
    desk.kit.hub.cleanup_expired_approvals().await;
    desk.kit.hub.cleanup_expired_approvals().await;
    assert_eq!(desk.status(&swept), ApprovalStatus::Timeout);
    assert_eq!(desk.resolved(), vec![json!(["timeout", "expired"]); 2]);
    assert_eq!(desk.type_in("ls\r").await, InputOutcome::Sent);
    assert_eq!(desk.wire.data(), "ls\r");
}

#[tokio::test]
async fn holding_is_bounded() {
    let desk = desk().await;
    assert_eq!(
        desk.kit.hub.try_hold_browser_input(&desk.ws, "x"),
        HoldOutcome::NotParked
    );
    desk.hold("sudo a\r").await;
    desk.seen.take();
    assert_eq!(
        desk.kit
            .hub
            .try_hold_browser_input(&desk.ws, &"x".repeat(39_999)),
        HoldOutcome::Held
    );
    assert_eq!(
        desk.kit.hub.try_hold_browser_input(&desk.ws, "yy"),
        HoldOutcome::TooLong
    );
    assert_eq!(desk.type_in("yy").await, InputOutcome::Blocked);
    assert_eq!(desk.seen.take()[0]["message"], "Input too long.");
    assert_eq!(desk.type_in("y").await, InputOutcome::Buffered);
}

#[tokio::test]
async fn request_ids_collide() {
    let desk = desk_with(WordGate {
        words: vec![("sudo", PolicyAction::Hold)],
        request_id: Some("fixed"),
        ..WordGate::default()
    })
    .await;
    assert_eq!(desk.hold("sudo a\r").await, "fixed");
    desk.decide("fixed", true).await.unwrap();
    assert_eq!(desk.type_in("sudo b\r").await, InputOutcome::Collision);
    assert_eq!(
        desk.seen.of_type("error")[0]["message"],
        "Approval request ID collision."
    );
    assert!(!desk.kit.hub.is_browser_parked(&desk.ws));
}

#[tokio::test]
async fn parking_is_fenced() {
    let desk = desk().await;
    let hub = &desk.kit.hub;
    let mut decision = PolicyDecision::new(PolicyAction::Hold);
    decision.timeout_s = i64::MIN;
    let generation = hub.browser_input_fence("w", &desk.ws).unwrap();
    let stale = hub
        .park_browser_for_approval("w", &desk.ws, "x", &decision, generation + 1)
        .await;
    assert_eq!(stale, Err(HubError::ApprovalOwnershipInvalid));
    let stranger = hub
        .park_browser_for_approval("w", &browser().0, "x", &decision, generation)
        .await;
    assert_eq!(stranger, Err(HubError::ApprovalOwnershipInvalid));
    assert_eq!(hub.approvals().pending_approvals().len(), 0);
    let id = hub
        .park_browser_for_approval("w", &desk.ws, "x", &decision, generation)
        .await
        .unwrap();
    assert_eq!(hub.approvals().get(&id).unwrap().expires_at, WALL);
}

/// Nobody else's input comes between a command and what follows it.
#[tokio::test]
async fn a_replay_is_not_interrupted() {
    let desk = desk().await;
    let hub = &desk.kit.hub;
    hub.release_ws_hijack("w", &desk.ws).await.unwrap();
    hub.set_input_mode("w", InputMode::Open).await.unwrap();
    let (other, _) = desk.kit.browser("w", Role::Operator).await;
    desk.wire.take();
    let id = desk.hold("sudo a\r").await;
    desk.type_in("ls\r").await;
    let gate = desk.wire.stall();
    let (deciding, wanted) = (hub.clone(), id.clone());
    let deciding =
        blocked(async move { deciding.resolve_approval(&wanted, true, None, None).await }).await;
    let typing = hub.clone();
    let typing =
        blocked(async move { typing.submit_browser_input("w", &other, "pwd\r").await }).await;
    assert_eq!(desk.type_in("id\r").await, InputOutcome::Buffered);
    gate.add_permits(9);
    deciding.await.unwrap().unwrap();
    assert_eq!(typing.await.unwrap(), Ok(InputOutcome::Sent));
    assert_eq!(desk.wire.data(), "sudo a\rls\rid\rpwd\r");
}

/// A decision that dies on the way refuses the command and lets the browser
/// type again, rather than leave both waiting for ever.
#[tokio::test]
async fn a_decision_that_dies_is_a_refusal() {
    let desk = desk().await;
    let hub = &desk.kit.hub;
    let id = desk.hold("sudo a\r").await;
    let gate = desk.wire.stall();
    let (deciding, wanted) = (hub.clone(), id.clone());
    let deciding =
        blocked(async move { deciding.resolve_approval(&wanted, true, None, None).await }).await;
    assert!(hub.is_browser_parked(&desk.ws));
    // The fake worker panics when it can never write again.
    gate.close();
    assert_eq!(deciding.await.unwrap(), None);
    let status = hub.approvals().get(&id).unwrap().status;
    assert_eq!(status, ApprovalStatus::Refused);
    assert!(!hub.is_browser_parked(&desk.ws));
}

/// A REST client's held command is delivered under the lease it was typed
/// under, and under no later one.
#[tokio::test]
async fn a_rest_command_needs_the_lease_it_was_held_under() {
    for (is_taken_anew, status) in [
        (false, ApprovalStatus::Approved),
        (true, ApprovalStatus::Refused),
    ] {
        let desk = desk().await;
        let hub = &desk.kit.hub;
        hub.release_ws_hijack("w", &desk.ws).await.unwrap();
        let lease = || RestHijackRequest {
            owner: "op".to_owned(),
            lease_s: 90,
            hijack_id: "h1".to_owned(),
            acquired_by: None,
        };
        hub.try_acquire_rest_hijack("w", lease()).await.unwrap();
        desk.wire.take();
        let held = hub.submit_rest_input("w", "h1", &desk.ws, "sudo a\r").await;
        let Ok(RestInputOutcome::Held { request_id, .. }) = held else {
            panic!("{held:?}");
        };
        if is_taken_anew {
            desk.kit
                .edit("w", |st| st.ownership_generation += 1_000_000);
        }
        let resolved = hub.resolve_approval(&request_id, true, None, None).await;
        assert_eq!(resolved.unwrap().status, status);
        let delivered = if is_taken_anew { "" } else { "sudo a\r" };
        assert_eq!(desk.wire.data(), delivered);
    }
}
