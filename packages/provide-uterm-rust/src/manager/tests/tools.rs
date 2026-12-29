// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::json;

use super::children::{command, is_alive};
use super::*;
use crate::manager::{ManagerTools, SpawnBatchRequest, TOOL_COUNT};

fn tools(fixture: &Fixture) -> ManagerTools {
    ManagerTools::new(Arc::clone(fixture))
}

fn batch(config_paths: Vec<String>, group_size: usize, group_delay: f64) -> SpawnBatchRequest {
    SpawnBatchRequest {
        config_paths,
        group_size,
        group_delay,
        name_style: "random".to_owned(),
        name_base: String::new(),
    }
}

#[tokio::test]
async fn every_tool_answers() {
    let fixture = Fixture::new();
    let tools = tools(&fixture);
    fixture.add("agent_001", "running");
    fixture.add("agent_002", "error");
    assert_eq!(tools.swarm_status(false)["total_agents"], 2);
    assert_eq!(tools.agent_list("")["total"], 2);
    assert_eq!(tools.agent_list("running")["total"], 1);
    assert_eq!(tools.agent_status("agent_001")["agent_id"], "agent_001");
    assert_eq!(tools.agent_pause("agent_001")["paused"], true);
    assert_eq!(tools.agent_resume("agent_001")["paused"], false);
    let restart = tools.agent_restart("agent_001");
    assert_eq!(
        (&restart["queued"], &restart["command"]["seq"]),
        (&json!(true), &json!(1))
    );
    assert_eq!(tools.swarm_set_desired(5)["desired_agents"], 5);
    assert!(tools.swarm_set_desired(201).contains_key("error"));
    assert_eq!(tools.agent_kill("agent_001").await["action"], "kill");
    assert_eq!(fixture.state("agent_001"), "stopped");
    assert_eq!(fixture.swarm_status().desired_agents, 4);
    assert_eq!(tools.swarm_pause()["paused"], true);
    assert_eq!(tools.swarm_resume()["paused"], false);
    assert_eq!(tools.swarm_kill_all().await["count"], 0);
    assert_eq!(tools.swarm_prune().await["pruned"], 2);
    assert_eq!(tools.swarm_clear().await["cleared"], 0);
    assert_eq!(TOOL_COUNT, 15);
}

#[tokio::test]
async fn unknown_agents_are_errors() {
    let fixture = Fixture::new();
    let tools = tools(&fixture);
    let missing = json!({"error": "Agent nope not found"});
    for answer in [
        tools.agent_status("nope"),
        tools.agent_kill("nope").await,
        tools.agent_pause("nope"),
        tools.agent_resume("nope"),
        tools.agent_restart("nope"),
        tools.agent_events("nope"),
    ] {
        assert_eq!(Value::Object(answer), missing);
    }
}

#[test]
fn events_are_actions_then_the_error() {
    let fixture = Fixture::new();
    fixture.add("agent_001", "error");
    fixture.edit("agent_001", |a| {
        a.error_message = Some("boom".to_owned());
        a.recent_actions = vec![json!({"action": "MOVE"}).as_object().unwrap().clone()];
    });
    let events = tools(&fixture).agent_events("agent_001");
    assert_eq!(
        events["events"][0],
        json!({"type": "action", "action": "MOVE"})
    );
    assert_eq!(events["events"][1]["message"], "boom");
}

#[test]
fn telemetry_is_left_out_unless_asked_for() {
    let fixture = Fixture::new();
    fixture.add("agent_001", "running");
    fixture.edit("agent_001", |a| a.error_message = Some("boom".to_owned()));
    let mut tools = tools(&fixture);
    tools.telemetry_fields = ["error_message", "error_type"].map(str::to_owned).into();
    let row = &tools.swarm_status(false)["agents"][0];
    assert_eq!(
        (row.get("error_message"), row.get("error_type")),
        (None, None)
    );
    assert_eq!(row["agent_id"], "agent_001");
    assert_eq!(
        tools.swarm_status(true)["agents"][0]["error_message"],
        "boom"
    );
}

#[tokio::test]
async fn kills_a_real_agent() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let pid = fixture.process("agent_001").pid();
    fixture.set_desired_raw(3);
    let killed = Value::Object(tools(&fixture).agent_kill("agent_001").await);
    let expected = json!({"agent_id": "agent_001", "action": "kill", "state": "stopped"});
    assert_eq!(killed, expected);
    assert_eq!(fixture.swarm_status().desired_agents, 2);
    assert!(!is_alive(pid));
}

#[tokio::test]
async fn a_batch_is_checked_and_estimated() {
    let fixture = Fixture::with(|config, options| {
        config.max_agents = 3;
        options.spawn_command = command(&["sleep", "30"]);
    });
    let tools = tools(&fixture);
    // The operator's own process is told the whole story; HTTP callers are not.
    let refused = tools.swarm_spawn_batch(batch(vec!["/outside/x.yaml".into()], 1, 0.0));
    let refused = refused.await["error"].as_str().unwrap().to_owned();
    assert!(refused.contains("outside config dir"), "{refused}");
    assert!(refused.contains("/outside/x.yaml"), "{refused}");

    let config = fixture.config("a.yaml");
    let over = tools.swarm_spawn_batch(batch(vec![config.clone(); 4], 1, 0.0));
    assert!(over.await.contains_key("error"));
    let started = tools
        .swarm_spawn_batch(batch(vec![config; 3], 0, 3600.0))
        .await;
    assert_eq!(started["status"], "spawning");
    assert_eq!(
        (&started["group_size"], &started["total_groups"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(started["estimated_time_seconds"], 7200.0);
    fixture.cancel_spawn().await;
}
