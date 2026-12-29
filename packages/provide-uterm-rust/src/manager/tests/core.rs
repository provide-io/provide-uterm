// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;

use super::children::{is_alive, wait_for};
use super::*;
use crate::manager::{SinkError, StatusSink};

#[test]
fn counts_agents_by_state() {
    let fixture = Fixture::new();
    for (id, state) in [
        ("agent_001", "running"),
        ("agent_002", "completed"),
        ("agent_003", "error"),
        ("agent_004", "stopped"),
        ("agent_005", "blocked"),
        ("agent_006", "recovering"),
        ("agent_007", "disconnected"),
        ("agent_008", "queued"),
    ] {
        fixture.add(id, state);
    }
    let status = fixture.swarm_status();
    assert_eq!(status.total_agents, 8);
    assert_eq!((status.running, status.completed), (3, 1));
    assert_eq!((status.errors, status.stopped), (3, 1));
}

#[tokio::test]
async fn pauses_resumes_and_prunes_the_fleet() {
    let fixture = Fixture::new();
    fixture.add("agent_001", "running");
    fixture.add("agent_002", "error");
    assert_eq!(fixture.pause_swarm()["affected"], 1);
    assert!(fixture.swarm_status().swarm_paused);
    assert!(fixture.agent("agent_001").unwrap().paused);
    assert!(!fixture.agent("agent_002").unwrap().paused);
    assert_eq!(fixture.resume_swarm()["resumed"], 1);
    assert!(!fixture.agent("agent_001").unwrap().paused);
    let pruned = Value::Object(fixture.prune_dead().await);
    assert_eq!(pruned, json!({"pruned": 1, "remaining": 1}));
    assert!(fixture.agent("agent_002").is_none());
}

#[tokio::test]
async fn pruning_stops_a_process_left_running() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let pid = fixture.process("agent_001").pid();
    fixture.edit("agent_001", |a| "stopped".clone_into(&mut a.state));
    assert_eq!(fixture.prune_dead().await["pruned"], 1);
    assert!(!fixture.has_process("agent_001") && !is_alive(pid));
}

#[tokio::test]
async fn kills_and_clears_the_fleet() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let killed = Value::Object(fixture.kill_all().await);
    assert_eq!(killed, json!({"killed": ["agent_001"], "count": 1}));
    fixture.spawn_agent(&config, "agent_002").await.unwrap();
    let pid = fixture.process("agent_002").pid();
    assert_eq!(fixture.clear_swarm().await["cleared"], 2);
    assert!(lock(&fixture.fleet).agents.is_empty() && !is_alive(pid));
}

#[derive(Default)]
struct Sink {
    messages: Mutex<Vec<String>>,
    broken: bool,
}

impl StatusSink for Sink {
    fn send_text(&self, message: &str) -> Result<(), SinkError> {
        if self.broken {
            return Err(SinkError);
        }
        lock(&self.messages).push(message.to_owned());
        Ok(())
    }
}

#[test]
fn broadcasts_to_sinks_and_drops_broken_ones() {
    let fixture = Fixture::new();
    fixture.broadcast_status();
    let sink = Arc::new(Sink::default());
    let id = fixture.register_sink(Arc::clone(&sink) as _);
    let broken = fixture.register_sink(Arc::new(Sink {
        broken: true,
        ..Sink::default()
    }));
    fixture.add("agent_001", "running");
    fixture.broadcast_status();
    let sent: Value = serde_json::from_str(&lock(&sink.messages)[0]).unwrap();
    assert_eq!(sent["agents"][0]["agent_id"], "agent_001");
    assert!(!fixture.unregister_sink(broken), "it is already gone");
    assert!(fixture.unregister_sink(id));
    fixture.broadcast_status();
    assert_eq!(lock(&sink.messages).len(), 1);
}

/// Loads `state` into a fresh manager.
fn loaded(state: &str) -> Fixture {
    let fixture = Fixture::new();
    fs::write(&fixture.config.state_file, state).unwrap();
    fixture.load_state();
    fixture
}

#[test]
fn saves_use_their_own_private_temporary_file() {
    let data = fs::read_to_string("../../spec/manager_state.json").unwrap();
    let row: Value = serde_json::from_str(&data).unwrap();
    let fixture = Fixture::new();
    let path = fixture.dir.path().join(row["name"].as_str().unwrap());
    let content = row["content"].as_str().unwrap();
    let neighbors: Vec<_> = row["neighbors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| fixture.dir.path().join(name.as_str().unwrap()))
        .collect();
    for neighbor in &neighbors {
        fs::write(neighbor, content).unwrap();
    }
    fixture.save_state();
    fixture.save_state();
    let mode = u32::from_str_radix(row["mode"].as_str().unwrap(), 8).unwrap();
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        mode
    );
    for neighbor in neighbors {
        assert_eq!(fs::read_to_string(neighbor).unwrap(), content);
    }
}

#[test]
fn state_survives_a_restart() {
    let fixture = Fixture::new();
    fixture.set_desired_raw(3);
    fixture.pause_swarm();
    fixture.add("agent_001", "running");
    fixture.save_state();
    let mode = fs::metadata(&fixture.config.state_file)
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);

    let restored = loaded(&fs::read_to_string(&fixture.config.state_file).unwrap());
    let mode = fs::metadata(&restored.config.state_file).unwrap();
    let mode = mode.permissions().mode();
    assert_eq!(
        mode & 0o777,
        0o600,
        "one that others could read is put right"
    );
    let status = restored.swarm_status();
    assert_eq!((status.desired_agents, status.swarm_paused), (3, true));
    assert_eq!(
        restored.state("agent_001"),
        "stopped",
        "its process is gone"
    );
}

#[test]
fn loading_keeps_present_agents_and_normalizes_others() {
    let fixture = Fixture::new();
    fixture.add("agent_keep", "unknown");
    let state = json!({
        "desired_agents": 3, "swarm_paused": true, "bust_respawn": true,
        "agents": {
            "agent_keep": {"state": "running"},
            "agent_run": {"state": "running"},
            "agent_queued": {"state": "queued"},
            "agent_done": {"state": "completed", "agent_id": "someone_else"},
            "agent_none": {},
            "agent_bad": 7,
        },
    });
    fs::write(&fixture.config.state_file, state.to_string()).unwrap();
    fixture.load_state();
    assert!(lock(&fixture.fleet).bust_respawn);
    for (id, state) in [
        ("agent_keep", "unknown"),
        ("agent_run", "stopped"),
        ("agent_queued", "stopped"),
        ("agent_done", "completed"),
        ("agent_none", "stopped"),
        ("agent_bad", ""),
    ] {
        assert_eq!(fixture.state(id), state, "{id}");
    }
    let done = fixture.agent("agent_done").unwrap();
    assert_eq!(done.agent_id, "agent_done", "the key names the agent");
}

#[test]
fn unusable_state_changes_nothing() {
    for state in [
        "{not json",
        "[]",
        "",
        r#"{"desired_agents": "x", "agents": 3}"#,
    ] {
        let fixture = loaded(state);
        assert!(lock(&fixture.fleet).agents.is_empty(), "{state}");
        assert_eq!(fixture.swarm_status().desired_agents, 0);
    }
    assert_eq!(
        loaded(r#"{"desired_agents": -4}"#)
            .swarm_status()
            .desired_agents,
        0
    );
    assert_eq!(
        loaded(r#"{"desired_agents": 1e18}"#)
            .swarm_status()
            .desired_agents,
        200
    );

    let directory = Fixture::new();
    fs::create_dir(&directory.config.state_file).unwrap();
    directory.load_state();
    let missing = Fixture::new();
    missing.load_state();
    assert!(lock(&missing.fleet).agents.is_empty());
}

#[test]
fn a_failed_save_leaves_no_temporary_file() {
    let unwritable =
        Fixture::with(|config, _| config.state_file = "/no/such/dir/state.json".into());
    unwritable.save_state();

    // A directory where the file goes: written, but not renamed.
    let occupied = Fixture::new();
    let path = occupied.dir.path().join("state.json");
    fs::create_dir_all(path.join("occupied")).unwrap();
    let entries = || fs::read_dir(occupied.dir.path()).unwrap().count();
    let before = entries();
    occupied.save_state();
    assert_eq!(entries(), before);
    assert!(path.is_dir());

    let disabled = Fixture::with(|config, _| config.state_file.clear());
    disabled.save_state();
    disabled.load_state();
}

#[tokio::test]
async fn background_loops_work_and_stop() {
    let fixture = Fixture::with(|config, _| {
        config.save_interval_s = 0.02;
        config.health_check_interval_s = 0;
    });
    let (stop, stopped) = watch::channel(false);
    let mut loops = fixture.start_background(&stopped);
    let saved = fixture.dir.path().join("state.json");
    wait_for("a saved state", || saved.exists()).await;
    wait_for("a sample", || fixture.timeseries().samples() > 0).await;
    stop.send(true).unwrap();
    let all = async { while loops.join_next().await.is_some() {} };
    let stopped = tokio::time::timeout(Duration::from_secs(5), all).await;
    stopped.expect("the loops must stop");
}

#[tokio::test]
async fn background_loops_stop_at_once_with_default_intervals() {
    let fixture = Fixture::with(|config, _| {
        config.save_interval_s = 0.0;
        config.timeseries_interval_s = 0;
    });
    assert_eq!(fixture.timeseries().interval_s(), 20);
    let (stop, stopped) = watch::channel(true);
    let mut loops = fixture.start_background(&stopped);
    drop(stop);
    let all = async { while loops.join_next().await.is_some() {} };
    let stopped = tokio::time::timeout(Duration::from_secs(5), all).await;
    stopped.expect("the loops must stop");
}
