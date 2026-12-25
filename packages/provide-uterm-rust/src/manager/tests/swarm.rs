// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use tokio::sync::watch;

use super::children::{command, is_alive, script, wait_for};
use super::*;
use crate::manager::SpawnBatchRequest;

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
    let (_cancel, stop) = watch::channel(false);
    let outcome = fixture.spawn_swarm(&batch(configs, 5, 0.0), stop).await;
    assert_eq!(outcome.started, ["agent_000", "agent_001"]);
    assert!(!outcome.cancelled);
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
    let (_cancel, stop) = watch::channel(false);
    let outcome = fixture.spawn_swarm(&batch(configs, 3, 0.0), stop).await;
    assert_eq!(outcome.started.len(), 2);
    assert_eq!(lock(&fixture.fleet).agents.len(), 2, "none past the limit");
}

#[tokio::test]
async fn a_cancelled_batch_stops_between_groups() {
    let fixture = Fixture::sleeping();
    let bad = fixture.config_with("bad.yaml", r#"{"worker_type": "nope"}"#);
    let good = fixture.config("good.yaml");
    let (cancel, stop) = watch::channel(false);
    cancel.send(true).unwrap();
    // A group size of 0 counts as 1: the bad config fails on its own, and the
    // wait before the good one sees the cancellation.
    let configs = vec![bad, good];
    let outcome = fixture.spawn_swarm(&batch(configs, 0, 3600.0), stop).await;
    assert!(outcome.started.is_empty() && outcome.cancelled);
    assert_eq!(fixture.state("agent_001"), "queued");
}

#[tokio::test]
async fn cancelling_stops_the_batch_in_progress() {
    let fixture = Fixture::sleeping();
    assert!(!fixture.cancel_spawn().await, "there is nothing to cancel");
    let configs = vec![fixture.config("a.yaml"), fixture.config("b.yaml")];
    fixture.start_spawn_swarm(batch(configs, 1, 3600.0)).await;
    wait_for("the first group", || fixture.has_process("agent_000")).await;
    assert!(fixture.cancel_spawn().await);
    assert_eq!(fixture.state("agent_001"), "queued");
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
