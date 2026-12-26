// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use tokio::sync::Notify;

use super::children::{command, is_alive, script, wait_for};
use super::*;
use crate::manager::{AgentSpawnPolicyGate, BoxFuture, SpawnBatchRequest};

fn batch(config_paths: Vec<String>, group_size: usize, group_delay: f64) -> SpawnBatchRequest {
    SpawnBatchRequest {
        config_paths,
        group_size,
        group_delay,
        name_style: "themed".to_owned(),
        name_base: "crew".to_owned(),
    }
}

#[tokio::test]
async fn registers_then_starts_a_batch() {
    let fixture = Fixture::running(script("exit 0"));
    let configs = vec![fixture.config("a.yaml"), fixture.config("b.yaml")];
    let started = fixture.spawn_swarm(&batch(configs, 5, 0.0)).await;
    assert_eq!(started, ["agent_000", "agent_001"]);
    let naming = lock(&fixture.supervisor.naming);
    assert_eq!(
        (naming.style.as_str(), naming.base.as_str()),
        ("themed", "crew")
    );
}

/// Go refuses the whole batch when it is exactly the size of the fleet.
#[tokio::test]
async fn a_batch_can_fill_the_fleet() {
    let fixture = Fixture::with(|config, options| {
        config.max_agents = 2;
        options.spawn_command = command(&["sleep", "30"]);
    });
    let configs = vec![fixture.config("a.yaml"); 3];
    let started = fixture.spawn_swarm(&batch(configs, 3, 0.0)).await;
    assert_eq!(started.len(), 2);
    assert_eq!(lock(&fixture.fleet).agents.len(), 2, "none past the limit");
}

#[tokio::test]
async fn an_agent_that_cannot_be_started_does_not_hold_up_its_batch() {
    let fixture = Fixture::sleeping();
    let bad = fixture.config_with("bad.yaml", r#"{"worker_type": "nope"}"#);
    let good = fixture.config("good.yaml");
    // A group size of 0 counts as 1.
    let started = fixture.spawn_swarm(&batch(vec![bad, good], 0, 0.0)).await;
    assert_eq!(started, ["agent_001"]);
    let failed = fixture.agent("agent_000").unwrap();
    assert_eq!(failed.state, "error");
    assert_eq!(failed.exit_reason.as_deref(), Some("launch_failed"));
}

#[tokio::test]
async fn cancelling_stops_the_batch_in_progress() {
    let fixture = Fixture::sleeping();
    assert!(!fixture.cancel_spawn().await, "there is nothing to cancel");
    let configs = vec![fixture.config("a.yaml"), fixture.config("b.yaml")];
    fixture.start_spawn_swarm(batch(configs, 1, 3600.0)).await;
    wait_for("the first group", || fixture.has_process("agent_000")).await;
    assert!(fixture.cancel_spawn().await);
    let never_started = fixture.agent("agent_001").unwrap();
    assert_eq!(never_started.state, "stopped");
    let reason = never_started.exit_reason.as_deref();
    assert_eq!(reason, Some("launch_cancelled"));
    assert!(!fixture.cancel_spawn().await, "it has been already");
}

#[tokio::test]
async fn respawns_an_agent_once_it_has_exited() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    let poll = Duration::from_millis(5);
    let patient = Duration::from_secs(10);

    fixture.add("agent_001", "stopped");
    fixture.edit("agent_001", |a| a.pending_command_seq = 4);
    fixture
        .respawn_after_exit("agent_001", &config, patient, poll)
        .await;
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.state, "running");
    assert_eq!(agent.pending_command_seq, 0, "it must not restart again");

    // It never exits.
    fixture.add("agent_002", "running");
    let brief = Duration::from_millis(20);
    fixture
        .respawn_after_exit("agent_002", &config, brief, poll)
        .await;
    assert!(!fixture.has_process("agent_002"));

    // It is not there.
    fixture
        .respawn_after_exit("ghost", &config, patient, poll)
        .await;

    // It has nothing to run.
    fixture.add("agent_003", "stopped");
    fixture
        .respawn_after_exit("agent_003", "/no/such.yaml", patient, poll)
        .await;
    assert_eq!(fixture.state("agent_003"), "stopped");
}

/// A worker that reports itself finished may still be running.
#[tokio::test]
async fn a_respawn_first_stops_the_old_process() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let old = fixture.process("agent_001").pid();
    fixture.edit("agent_001", |a| "completed".clone_into(&mut a.state));
    let patient = Duration::from_secs(10);
    fixture
        .respawn_after_exit("agent_001", &config, patient, Duration::from_millis(5))
        .await;
    assert!(!is_alive(old));
    assert_ne!(fixture.process("agent_001").pid(), old);
}

/// Lets nobody start before it is told to.
struct SlowGate(Notify);

impl AgentSpawnPolicyGate for SlowGate {
    fn intercept_spawn<'a>(&'a self, _: &'a str, _: &'a str, _: &'a Object) -> BoxFuture<'a, bool> {
        Box::pin(async {
            self.0.notified().await;
            true
        })
    }
}

/// It is waited for and ended, not left to nobody.
#[tokio::test]
async fn an_agent_that_is_being_started_does_not_outlive_the_fleet() {
    let gate = Arc::new(SlowGate(Notify::new()));
    let slow = Arc::clone(&gate);
    let fixture = Fixture::with(|_, options| {
        options.spawn_command = command(&["sleep", "30"]);
        options.policy_gate = slow;
    });
    let config = fixture.config("agent.yaml");
    let manager = Arc::clone(&fixture.manager);
    let starting = tokio::spawn(async move { manager.spawn_agent(&config, "mine").await });
    wait_for("the start", || lock(&fixture.fleet).is_coming("mine")).await;
    let manager = Arc::clone(&fixture.manager);
    let ending = tokio::spawn(async move { manager.kill_all().await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!ending.is_finished(), "it waits");
    gate.0.notify_one();
    starting.await.unwrap().unwrap();
    assert_eq!(ending.await.unwrap()["killed"][0], "mine");
    assert_eq!(fixture.state("mine"), "stopped");
    assert!(!fixture.has_process("mine"));

    // One that waits for its turn in the background is not started at all.
    let config = fixture.config("agent.yaml");
    fixture.start_spawn_swarm(batch(vec![config], 1, 0.0)).await;
    wait_for("the launch", || lock(&fixture.fleet).is_coming("agent_000")).await;
    let killed = fixture.kill_all().await;
    assert_eq!(killed["count"], 0);
    assert_eq!(fixture.state("agent_000"), "stopped");
}

/// Its place stays its own, and nobody takes it for one that has finished.
#[tokio::test]
async fn an_agent_that_is_to_restart_counts_until_it_is_removed() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "mine").await.unwrap();
    fixture.set_desired_raw(1);
    let old = fixture.process("mine").pid();
    fixture.restart_in_background("mine", config);
    fixture.edit("mine", |agent| "completed".clone_into(&mut agent.state));
    assert_eq!(fixture.prune_dead().await["pruned"], 0);
    fixture.handle_desired_state().await;
    assert_eq!(lock(&fixture.fleet).agents.len(), 1, "it is on its way");
    // Removed, it does not come back.
    let (status, answer) = fixture.delete("/agent/mine").await;
    assert_eq!((status, &answer["result"]["killed"]), (200, &"mine".into()));
    assert!(!is_alive(old) && !lock(&fixture.fleet).is_coming("mine"));
}
