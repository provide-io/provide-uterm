// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;

use super::children::{command, is_alive, script, FakeProcess};
use super::*;
use crate::manager::monitor::{pick_config, set_exit_state, RespawnBackoff};
use crate::manager::{now_unix, GroupSignal};

fn queued(id: &str, config: &str) -> AgentStatus {
    AgentStatus::queued(id, config)
}

fn launching_at_once() -> Fixture {
    Fixture::with(|_, options| {
        options.queued_launch_delay_s = 0.0;
        options.spawn_command = command(&["sleep", "30"]);
    })
}

fn reason(fixture: &Fixture, id: &str) -> String {
    fixture.agent(id).unwrap().exit_reason.unwrap_or_default()
}

async fn run_to_exit(fixture: &Fixture) {
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let process = fixture.process("agent_001");
    process.wait_exit(Duration::from_secs(10)).await.unwrap();
    fixture.handle_exited_processes();
    assert!(!fixture.has_process("agent_001"));
}

#[tokio::test]
async fn a_clean_exit_completes_the_agent() {
    let fixture = Fixture::running(script("exit 0"));
    run_to_exit(&fixture).await;
    assert_eq!(fixture.state("agent_001"), "completed");
    assert_eq!(reason(&fixture, "agent_001"), "target_reached");
}

#[tokio::test]
async fn a_failed_exit_is_an_error() {
    let fixture = Fixture::running(script("exit 3"));
    run_to_exit(&fixture).await;
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.state, "error");
    assert_eq!(agent.exit_reason.as_deref(), Some("exit_code_3"));
    let message = "Process exited with code 3";
    assert_eq!(agent.error_message.as_deref(), Some(message));
}

#[test]
fn a_reported_error_outranks_a_clean_exit() {
    let mut agent = AgentStatus::new("agent_001");
    agent.error_message = Some("boom".to_owned());
    set_exit_state(&mut agent, 0, 1.0);
    assert_eq!(agent.state, "error");
    let reason = "reported_error_then_exit_0";
    assert_eq!(agent.exit_reason.as_deref(), Some(reason));

    let mut agent = AgentStatus::new("agent_002");
    agent.state = "error".to_owned();
    agent.exit_reason = Some("kept".to_owned());
    set_exit_state(&mut agent, 0, 1.0);
    assert_eq!(agent.exit_reason.as_deref(), Some("kept"));
}

#[tokio::test]
async fn an_exited_process_without_an_agent_is_dropped() {
    let fixture = Fixture::new();
    let process = FakeProcess {
        exit: Some(0),
        ..FakeProcess::default()
    };
    lock(&fixture.fleet)
        .processes
        .insert("agent_009".to_owned(), Arc::new(process));
    fixture.handle_exited_processes();
    assert!(!fixture.has_process("agent_009"));
}

#[tokio::test]
async fn silence_past_the_heartbeat_timeout_stops_the_agent() {
    let fixture = Fixture::with(|config, options| {
        config.heartbeat_timeout_s = 5.0;
        options.spawn_command = command(&["sleep", "30"]);
    });
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let pid = fixture.process("agent_001").pid();
    fixture.handle_heartbeat_timeouts().await;
    assert_eq!(
        fixture.state("agent_001"),
        "running",
        "it is within the timeout"
    );

    fixture.edit("agent_001", |a| a.last_update_time = now_unix() - 10.0);
    fixture.handle_heartbeat_timeouts().await;
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.state, "error");
    assert_eq!(agent.error_type.as_deref(), Some("HeartbeatTimeout"));
    assert_eq!(agent.exit_reason.as_deref(), Some("heartbeat_timeout"));
    assert_eq!(
        agent.error_message.as_deref(),
        Some("No heartbeat in 5s - agent process may have crashed or is stuck")
    );
    assert!(!is_alive(pid));
}

#[tokio::test]
async fn a_failed_launch_marks_the_agent() {
    let fixture = Fixture::sleeping();
    fixture.insert(queued("agent_001", "/does/not/exist.yaml"));
    fixture
        .launch_queued_agent("agent_001", "/does/not/exist.yaml")
        .await;
    let agent = fixture.agent("agent_001").unwrap();
    assert_eq!(agent.state, "error");
    assert_eq!(agent.exit_reason.as_deref(), Some("launch_failed"));
    let message = "Launch failed: Config not found: /does/not/exist.yaml";
    assert_eq!(agent.error_message.as_deref(), Some(message));
}

#[tokio::test]
async fn launches_an_agent_left_queued() {
    let fixture = launching_at_once();
    let config = fixture.config("agent.yaml");
    fixture.insert(queued("agent_001", &config));
    fixture.handle_stale_queued();
    assert_eq!(
        fixture.state("agent_001"),
        "queued",
        "the first pass only notes it"
    );
    fixture.handle_stale_queued();
    fixture.wait_for_launches().await;
    assert_eq!(fixture.state("agent_001"), "running");
    assert!(fixture.has_process("agent_001"));
}

#[tokio::test]
async fn stops_a_queued_agent_with_nothing_to_run() {
    let fixture = launching_at_once();
    fixture.insert(queued("agent_001", ""));
    fixture.handle_stale_queued();
    fixture.handle_stale_queued();
    assert_eq!(fixture.state("agent_001"), "stopped");
    assert_eq!(reason(&fixture, "agent_001"), "no_config");
}

#[tokio::test]
async fn leaves_queued_agents_to_the_desired_state() {
    let fixture = launching_at_once();
    let config = fixture.config("agent.yaml");
    fixture.insert(queued("agent_001", &config));
    fixture.set_desired_raw(2);
    fixture.handle_stale_queued();
    fixture.handle_stale_queued();
    assert_eq!(fixture.state("agent_001"), "queued");
}

#[tokio::test]
async fn forgets_when_a_started_agent_was_queued() {
    let fixture = launching_at_once();
    fixture.add("agent_001", "running");
    let since = &fixture.supervisor.queued_since;
    lock(since).insert("agent_001".to_owned(), 1.0);
    lock(since).insert("agent_gone".to_owned(), 1.0);
    fixture.handle_stale_queued();
    assert!(lock(since).is_empty());
    assert_eq!(fixture.state("agent_001"), "running");
}

fn set_activity(fixture: &Fixture, id: &str, activity: &str) {
    fixture.edit(id, |a| {
        a.extra
            .insert("activity_context".to_owned(), json!(activity));
    });
}

#[tokio::test]
async fn stops_a_bust_agent() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    let pid = fixture.process("agent_001").pid();
    set_activity(&fixture, "agent_001", "bust");
    lock(&fixture.fleet).bust_respawn = true;
    fixture.handle_bust_respawn().await;
    assert_eq!(fixture.state("agent_001"), "stopped");
    assert_eq!(reason(&fixture, "agent_001"), "bust_respawn");
    assert!(!fixture.has_process("agent_001") && !is_alive(pid));
}

#[tokio::test]
async fn bust_respawn_only_applies_where_it_should() {
    let fixture = Fixture::new();
    fixture.add("agent_001", "running");
    set_activity(&fixture, "agent_001", "BUST");
    for (enabled, paused, state, activity) in [
        (false, false, "running", "BUST"),
        (true, true, "running", "BUST"),
        (true, false, "running", "IDLE"),
        (true, false, "stopped", "BUST"),
    ] {
        {
            let mut fleet = lock(&fixture.fleet);
            fleet.bust_respawn = enabled;
            fleet.swarm_paused = paused;
        }
        fixture.edit("agent_001", |a| state.clone_into(&mut a.state));
        set_activity(&fixture, "agent_001", activity);
        fixture.handle_bust_respawn().await;
        assert_eq!(fixture.state("agent_001"), state);
        assert_eq!(reason(&fixture, "agent_001"), "");
    }
}

fn age(path: &Path, seconds: u64) {
    let when = SystemTime::now() - Duration::from_secs(seconds);
    fs::File::options()
        .append(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

#[test]
fn cleans_up_old_worker_logs() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.cleanup_old_worker_logs(),
        0,
        "there is no directory yet"
    );
    let dir = fixture.log_dir();
    fs::create_dir_all(dir.join("sub.log")).unwrap();
    fixture.add("agent_active", "running");
    let old = 10 * 86_400;
    let write = |name: &str, seconds| {
        let path = dir.join(name);
        fs::write(&path, "x").unwrap();
        age(&path, seconds);
        path
    };
    let gone = [
        write("agent_009.log.prev", old),
        write("agent_050.log", old),
    ];
    let kept = [
        write("agent_active.log", old),
        write("agent_010.log.prev", 0),
        write("agent_011.log", 86_400),
        write("notes.txt", old),
    ];
    assert_eq!(fixture.cleanup_old_worker_logs(), 2);
    assert!(gone.iter().all(|path| !path.exists()));
    assert!(kept.iter().all(|path| path.exists()));
}

#[test]
fn picks_a_config_from_the_living_then_the_dead_then_the_last() {
    let with = |config: &str| [queued("x", config)];
    let last = || Some("last".to_owned());
    let pick = |active: &[_], dead: &[_], last| pick_config(active, dead, last).unwrap_or_default();
    assert_eq!(pick(&with("a"), &with("d"), last()), "a");
    assert_eq!(pick(&with(""), &with("d"), last()), "d");
    assert_eq!(pick(&[], &[], last()), "last");
    assert_eq!(pick(&[], &[], None), "");
}

#[tokio::test]
async fn kills_the_excess_from_the_highest_id_down() {
    let fixture = Fixture::new();
    fixture.add("agent_001", "running");
    fixture.add("agent_002", "running");
    let active = |fixture: &Fixture| {
        lock(&fixture.fleet)
            .agents
            .values()
            .cloned()
            .collect::<Vec<_>>()
    };
    fixture.kill_excess(1, &active(&fixture)).await;
    assert!(fixture.agent("agent_002").is_none());
    assert!(fixture.agent("agent_001").is_some());
    fixture.kill_excess(5, &active(&fixture)).await;
    assert!(fixture.agent("agent_001").is_none());
}

#[tokio::test]
async fn an_idle_desired_state_does_nothing() {
    let fixture = Fixture::sleeping();
    fixture.add("agent_001", "error");
    fixture.handle_desired_state().await;
    fixture.set_desired_raw(2);
    lock(&fixture.fleet).swarm_paused = true;
    fixture.handle_desired_state().await;
    assert_eq!(fixture.state("agent_001"), "error");
    // Wanted, but nothing says what to run.
    lock(&fixture.fleet).swarm_paused = false;
    fixture.handle_desired_state().await;
    assert!(lock(&fixture.fleet).agents.is_empty());
}

#[tokio::test]
async fn scales_up_to_the_desired_state() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    fixture.set_desired_raw(3);
    fixture.handle_desired_state().await;
    fixture.wait_for_launches().await;
    assert_eq!(fixture.swarm_status().running, 3);
    assert_eq!(lock(&fixture.fleet).processes.len(), 3);
}

#[tokio::test]
async fn scales_down_to_the_desired_state() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    for id in ["agent_001", "agent_002"] {
        fixture.spawn_agent(&config, id).await.unwrap();
    }
    let pid = fixture.process("agent_002").pid();
    fixture.set_desired_raw(1);
    fixture.handle_desired_state().await;
    assert!(fixture.agent("agent_002").is_none() && !is_alive(pid));
    assert_eq!(fixture.state("agent_001"), "running");
}

#[tokio::test]
async fn never_scales_past_the_fleet_limit() {
    let fixture = Fixture::with(|config, options| {
        config.max_agents = 2;
        options.spawn_command = command(&["sleep", "30"]);
    });
    let config = fixture.config("agent.yaml");
    fixture.spawn_agent(&config, "agent_001").await.unwrap();
    fixture.set_desired_raw(10);
    fixture.handle_desired_state().await;
    fixture.wait_for_launches().await;
    assert_eq!(lock(&fixture.fleet).processes.len(), 2);
}

#[tokio::test]
async fn prunes_dead_agents_and_their_processes() {
    let fixture = Fixture::new();
    fixture.set_desired_raw(1);
    fixture.add("agent_001", "error");
    fixture.add("agent_002", "running");
    let process = Arc::new(FakeProcess::default());
    lock(&fixture.fleet)
        .processes
        .insert("agent_001".to_owned(), Arc::clone(&process) as _);
    fixture.handle_desired_state().await;
    assert!(fixture.agent("agent_001").is_none() && !fixture.has_process("agent_001"));
    assert_eq!(*lock(&process.signals), [GroupSignal::Terminate]);
}

#[test]
fn backoff_grows_after_the_first_failure_and_resets() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut backoff = RespawnBackoff::default();
    assert!(!backoff.is_waiting(start));
    backoff.failed(start);
    assert!(
        !backoff.is_waiting(start),
        "one failure is replaced at once"
    );
    for delay in [10, 20, 40, 80, 160, 300, 300] {
        backoff.failed(start);
        assert!(backoff.is_waiting(after(delay - 1)), "{delay}");
        assert!(!backoff.is_waiting(after(delay)), "{delay}");
    }
    for _ in 0..100 {
        backoff.failed(start);
    }
    assert!(!backoff.is_waiting(after(300)));
    backoff.reset();
    assert!(!backoff.is_waiting(start));
}

/// A worker that dies at once must not be restarted on every pass, nor its
/// config forgotten while waiting.
#[tokio::test]
async fn a_crash_loop_backs_off() {
    let fixture = Fixture::running(script("exit 1"));
    let config = fixture.config("agent.yaml");
    fixture.insert(AgentStatus {
        config: Some(config),
        state: "error".to_owned(),
        ..AgentStatus::new("agent_dead")
    });
    fixture.set_desired_raw(1);
    let settle = || async {
        fixture.wait_for_launches().await;
        let processes: Vec<_> = lock(&fixture.fleet).processes.values().cloned().collect();
        for process in processes {
            process.wait_exit(Duration::from_secs(10)).await.unwrap();
        }
    };
    fixture.supervise().await;
    settle().await;
    assert!(
        fixture.has_process("agent_000"),
        "the first failure is replaced"
    );
    for _ in 0..5 {
        fixture.supervise().await;
        settle().await;
    }
    assert!(
        lock(&fixture.fleet).agents.is_empty(),
        "the second must wait"
    );
    fixture.set_desired(1);
    fixture.supervise().await;
    settle().await;
    assert!(
        fixture.has_process("agent_001"),
        "an operator overrides the wait"
    );
}
