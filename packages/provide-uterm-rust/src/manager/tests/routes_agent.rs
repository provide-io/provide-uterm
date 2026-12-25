// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::json;

use std::time::Duration;

use super::children::{is_alive, wait_for};
use super::*;
use crate::manager::GroupSignal;

fn ids(body: &Value) -> Vec<&str> {
    let rows = body["agents"].as_array().unwrap();
    rows.iter()
        .map(|a| a["agent_id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn agents_are_filtered_and_sorted() {
    let fixture = Fixture::new();
    fixture.seed("agent_001");
    fixture.edit("agent_001", |a| a.last_update_time = 100.0);
    fixture.seed("agent_002");
    fixture.edit("agent_002", |a| {
        a.last_update_time = 200.0;
        a.state = "error".to_owned();
    });
    fixture.add("agent_003", "running");
    fixture.add("agent_004", "stopped");

    let (status, all) = fixture.get("/agents").await;
    assert_eq!((status, &all["total"]), (200, &json!(4)));
    // Newest first, and the higher id first among equals.
    assert_eq!(
        ids(&all),
        ["agent_002", "agent_001", "agent_004", "agent_003"]
    );
    assert_eq!(all["agents"][0]["interactive"], true);
    assert_eq!(all["agents"][3]["interactive"], false);
    let (_, running) = fixture.get("/agents?state=running").await;
    assert_eq!(ids(&running), ["agent_001", "agent_003"]);
    let (_, interactive) = fixture.get("/agents?interactive_only=true").await;
    assert_eq!(ids(&interactive), ["agent_002", "agent_001"]);
}

#[tokio::test]
async fn one_agent_is_described() {
    let fixture = Fixture::new();
    fixture.seed("agent_001");
    let expected = Value::Object(fixture.agent("agent_001").unwrap().to_map());
    for route in ["status", "details"] {
        let answer = fixture.get(&format!("/agent/agent_001/{route}")).await;
        assert_eq!(answer, (200, expected.clone()));
        assert_eq!(fixture.get(&format!("/agent/nope/{route}")).await.0, 404);
    }
    let answer = fixture.get("/agent/agent_001/session-data").await;
    assert_eq!(
        answer,
        (503, json!({"error": "Identity store not configured"}))
    );
}

#[tokio::test]
async fn workers_register() {
    let fixture = Fixture::with(|config, _| config.max_agents = 1);
    let register = |id: &str, body: &str| {
        let (target, body) = (format!("/agent/{id}/register"), body.to_owned());
        let fixture = &fixture;
        async move { fixture.post(&target, &body).await }
    };
    let answer = register("agent_001", r#"{"state": "running", "goal": "x"}"#).await;
    assert_eq!(answer, (200, json!({"ok": true, "created": true})));
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.session_id.as_deref(), Some("agent_001"));
    assert_eq!(
        (agent.state.as_str(), &agent.extra["goal"]),
        ("running", &json!("x"))
    );

    // A second registration merges, and cannot take another agent's id.
    let body = r#"{"agent_id": "agent_002", "session_id": "s", "pid": 7}"#;
    let answer = register("agent_001", body).await;
    assert_eq!(answer, (200, json!({"ok": true, "created": false})));
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(
        (agent.agent_id.as_str(), agent.state.as_str()),
        ("agent_001", "running")
    );
    assert_eq!(
        (agent.session_id.as_deref(), agent.pid),
        (Some("s"), Some(7))
    );

    let answer = register("agent_001", r#"{"paused": true, "config": "/x"}"#).await;
    let error = "register may not set operator-authority fields: ['config', 'paused']";
    assert_eq!(answer, (422, json!({"error": error})));
    let invalid = (422, json!({"error": "invalid agent_id"}));
    assert_eq!(register("bad$id", "{}").await, invalid);
    assert_eq!(register("bad@id", "{}").await, invalid);
    assert_eq!(register("..%2Fescape", "{}").await, invalid);
    let unreadable = (422, json!({"error": "invalid request body"}));
    assert_eq!(register("agent_001", "{not json").await, unreadable);
    let full = (429, json!({"error": "Max agents (1) reached"}));
    assert_eq!(register("agent_777", "{}").await, full);
}

/// The fields a worker makes up accumulate, whatever each request holds.
#[tokio::test]
async fn an_agent_record_cannot_grow_without_bound() {
    let fixture = Fixture::new();
    let mut answers = Vec::new();
    for field in ["a", "b", "c"] {
        let body = json!({field: "x".repeat(400_000)}).to_string();
        answers.push(fixture.post("/agent/agent_001/register", &body).await.0);
    }
    assert_eq!(answers, [200, 200, 422]);
}

#[tokio::test]
async fn workers_report_their_status() {
    let fixture = Fixture::new();
    let body = json!({
        "pid": 42, "started_at": 100, "stopped_at": null, "state": "running",
        "last_action": "MOVE", "last_action_time": 5, "error_message": "e",
        "error_type": "T", "error_timestamp": 9, "exit_reason": "done",
        "recent_actions": [{"action": "X"}], "reported_at": 100,
        "config": "/etc/passwd", "is_hijacked": true,
    });
    let answer = fixture
        .post("/agent/agent_001/status", &body.to_string())
        .await;
    assert_eq!(answer, (200, json!({"ok": true, "paused": false})));
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!((agent.pid, agent.started_at), (Some(42), Some(100.0)));
    assert_eq!(agent.last_action.as_deref(), Some("MOVE"));
    assert_eq!(agent.exit_reason.as_deref(), Some("done"));
    assert_eq!(agent.recent_actions.len(), 1);
    assert_eq!(
        (agent.config, agent.is_hijacked),
        (None, false),
        "not a worker's to set"
    );

    let older = r#"{"state": "error", "reported_at": 50}"#;
    let answer = fixture.post("/agent/agent_001/status", older).await;
    assert_eq!(
        answer,
        (200, json!({"ok": true, "ignored": "stale_report"}))
    );
    assert_eq!(fixture.state("agent_001"), "running");

    // Fields that have no meaning are ignored; `null` clears the others.
    let odd = r#"{"pid": 0, "state": null, "error_message": null, "started_at": null}"#;
    assert_eq!(fixture.post("/agent/agent_001/status", odd).await.0, 200);
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!((agent.pid, agent.state.as_str()), (Some(42), "running"));
    assert_eq!((agent.error_message, agent.started_at), (None, None));

    for (target, body) in [("agent_001", "{bad"), ("bad@id", "{}")] {
        let target = format!("/agent/{target}/status");
        assert_eq!(fixture.post(&target, body).await.0, 422);
    }
}

#[tokio::test]
async fn a_full_fleet_takes_no_new_reporters() {
    let fixture = Fixture::with(|config, _| config.max_agents = 1);
    fixture.add("agent_001", "running");
    let answer = fixture.post("/agent/agent_002/status", "{}").await;
    assert_eq!(answer, (429, json!({"error": "Max agents (1) reached"})));
    assert!(fixture.agent("agent_002").is_none());
    assert_eq!(fixture.post("/agent/agent_001/status", "{}").await.0, 200);
}

#[tokio::test]
async fn a_command_reaches_the_worker_once() {
    let fixture = Fixture::new();
    fixture.seed("agent_001");
    let queued = fixture
        .post("/agent/agent_001/set-goal?goal=win%20big", "")
        .await;
    let payload = json!({"goal": "win big"});
    let command = json!({"seq": 1, "type": "set_goal", "payload": payload, "replaces": null});
    assert_eq!(
        queued,
        (
            200,
            json!({
                "agent_id": "agent_001", "action": "set_goal", "source": "worker_queue",
                "applied": false, "queued": true, "state": "running",
                "result": {"goal": "win big", "queued_command": command},
            })
        )
    );
    let (_, answer) = fixture.post("/agent/agent_001/status", "{}").await;
    let sent = json!({"seq": 1, "type": "set_goal", "payload": payload});
    assert_eq!(answer["manager_command"], sent);
    let ack = r#"{"last_manager_command_seq": 1}"#;
    let (_, answer) = fixture.post("/agent/agent_001/status", ack).await;
    assert_eq!(answer, json!({"ok": true, "paused": false}));
}

#[tokio::test]
async fn a_directive_is_queued_and_cancelled() {
    let fixture = Fixture::new();
    fixture.seed("agent_001");
    let body = r#"{"directive": "go", "turns": 3}"#;
    let (status, answer) = fixture.post("/agent/agent_001/set-directive", body).await;
    assert_eq!((status, &answer["action"]), (200, &json!("set_directive")));
    assert_eq!(
        answer["result"]["queued_command"]["payload"],
        json!({"directive": "go", "turns": 3})
    );

    let (_, answer) = fixture.post("/agent/agent_001/cancel-command", "{}").await;
    assert_eq!(
        (&answer["applied"], &answer["source"]),
        (&json!(true), &json!("manager"))
    );
    assert_eq!(answer["result"]["cancelled"], true);
    let reason = &answer["result"]["cancelled_command"]["cancelled_reason"];
    assert_eq!(reason, "operator_cancelled");
    let (_, answer) = fixture.post("/agent/agent_001/cancel-command", "{}").await;
    let nothing = json!({"cancelled": false, "reason": "no_pending_command"});
    assert_eq!(
        (&answer["applied"], &answer["result"]),
        (&json!(false), &nothing)
    );

    let (_, answer) = fixture.post("/agent/agent_001/set-directive", "{bad").await;
    assert_eq!(answer["result"]["directive"], "");
}

#[tokio::test]
async fn agents_are_paused_resumed_and_restarted() {
    let fixture = Fixture::new();
    fixture.add("agent_001", "running");
    for (action, paused) in [("pause", true), ("resume", false), ("restart", false)] {
        let (status, body) = fixture
            .post(&format!("/agent/agent_001/{action}"), "")
            .await;
        assert_eq!((status, &body["action"]), (200, &json!(action)));
        assert_eq!(body["result"]["queued_command"]["type"], action);
        assert_eq!(fixture.agent("agent_001").unwrap().paused, paused);
    }
    assert!(
        lock(&fixture.supervisor.restarting).is_empty(),
        "it has no config"
    );
}

#[tokio::test]
async fn controls_need_a_known_agent() {
    let fixture = Fixture::new();
    for action in [
        "pause",
        "resume",
        "restart",
        "set-goal",
        "set-directive",
        "cancel-command",
    ] {
        let answer = fixture.post(&format!("/agent/nope/{action}"), "{}").await;
        assert_eq!(
            answer,
            (404, json!({"error": "Agent nope not found"})),
            "{action}"
        );
    }
}

/// The worker exits on the command and the manager starts it again.
#[tokio::test]
async fn a_restart_replaces_the_process() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let old = fixture.process("agent_001");
    for _ in 0..2 {
        let (status, _) = fixture.post("/agent/agent_001/restart", "").await;
        assert_eq!(status, 200);
    }
    assert_eq!(
        lock(&fixture.supervisor.restarts).len(),
        1,
        "one watcher per agent"
    );
    old.signal_group(GroupSignal::Terminate).unwrap();
    old.wait_exit(Duration::from_secs(10)).await.unwrap();
    fixture.handle_exited_processes();
    wait_for("the respawn", || fixture.has_process("agent_001")).await;
    assert_ne!(fixture.process("agent_001").pid(), old.pid());
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(
        (agent.state.as_str(), agent.pending_command_seq),
        ("running", 0)
    );
}

#[tokio::test]
async fn a_finished_agent_is_removed() {
    let fixture = Fixture::new();
    assert_eq!(fixture.delete("/agent/nope").await.0, 404);
    fixture.add("agent_001", "completed");
    let (status, body) = fixture.delete("/agent/agent_001").await;
    assert_eq!((status, &body["state"]), (200, &json!("removed")));
    assert_eq!(
        body["result"],
        json!({"removed": "agent_001", "desired_agents": 0})
    );
    assert!(fixture.agent("agent_001").is_none());
}

#[tokio::test]
async fn a_live_agent_is_killed() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let pid = fixture.process("agent_001").pid();
    fixture.set_desired_raw(2);
    let (status, body) = fixture.delete("/agent/agent_001").await;
    let result = json!({"killed": "agent_001", "desired_agents": 1});
    assert_eq!((status, &body["result"]), (200, &result));
    assert!(!is_alive(pid));

    // One that reports itself finished is removed, and does not live on.
    fixture.spawn_agent(&config, "agent_002").await.unwrap();
    let pid = fixture.process("agent_002").pid();
    fixture.edit("agent_002", |a| "completed".clone_into(&mut a.state));
    let (_, body) = fixture.delete("/agent/agent_002").await;
    assert_eq!(body["result"]["removed"], "agent_002");
    wait_for("the process to die", || !is_alive(pid)).await;
}

#[tokio::test]
async fn events_are_newest_first() {
    let fixture = Fixture::new();
    let missing = json!({"error": "Agent nope not found", "events": []});
    assert_eq!(fixture.get("/agent/nope/events").await, (404, missing));

    fixture.add("agent_001", "error");
    fixture.edit("agent_001", |a| {
        a.error_message = Some("boom".to_owned());
        a.error_type = Some("Kaboom".to_owned());
        a.error_timestamp = Some(30.5);
        let action = |time| json!({"time": time, "action": "MOVE", "sector": 7});
        let mut actions: Vec<Value> = (0..60).map(action).collect();
        actions.push(json!({"time": 99}));
        a.recent_actions = crate::manager::models::rows(Value::Array(actions));
    });
    let (_, body) = fixture.get("/agent/agent_001/events").await;
    let events = body["events"].as_array().unwrap();
    assert_eq!((events.len(), &body["state"]), (50, &json!("error")));
    assert_eq!(events[0]["action"], "UNKNOWN");
    assert_eq!(
        events[1],
        json!({"timestamp": 59.0, "type": "action", "action": "MOVE", "sector": 7,
               "result": null, "details": null})
    );
    assert_eq!(
        events[30],
        json!({"timestamp": 30.5, "type": "error", "error_type": "Kaboom",
               "error_message": "boom", "state": "error"})
    );

    fixture.add("agent_002", "running");
    fixture.edit("agent_002", |a| a.last_update_time = 123.0);
    let (_, body) = fixture.get("/agent/agent_002/events").await;
    let expected = json!([{"timestamp": 123.0, "type": "status_update", "state": "running"}]);
    assert_eq!(body["events"], expected);
}
