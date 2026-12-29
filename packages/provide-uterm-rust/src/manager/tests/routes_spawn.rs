// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use percent_encoding::NON_ALPHANUMERIC;
use serde_json::json;

use super::children::{command, is_alive};
use super::*;
use crate::manager::log::capture;

const SPAWN_FAILED: &str = "agent spawn failed; the manager log has the cause";

fn spawn_target(config: &str) -> String {
    let encoded = percent_encoding::utf8_percent_encode(config, NON_ALPHANUMERIC);
    format!("/swarm/spawn?config_path={encoded}")
}

fn batch(config: &str) -> String {
    json!({"config_paths": [config]}).to_string()
}

fn refused(message: &str) -> (u16, Value) {
    (400, json!({"error": message}))
}

#[tokio::test]
async fn spawns_a_real_process() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    let target = format!("{}&agent_id=agent_001", spawn_target(&config));
    let answer = fixture.post(&target, "").await;
    let pid = fixture.process("agent_001").pid();
    assert_eq!(answer, (200, json!({"agent_id": "agent_001", "pid": pid})));
    assert_eq!(fixture.state("agent_001"), "running");

    // Without an id one is allocated.
    let (status, body) = fixture.post(&spawn_target(&config), "").await;
    assert_eq!((status, &body["agent_id"]), (200, &json!("agent_002")));
    let (_, killed) = fixture.post("/swarm/kill-all", "").await;
    assert_eq!(killed["count"], 2);
    assert!(!is_alive(pid));
}

#[tokio::test]
async fn refusals_name_the_rule_and_not_the_sandbox() {
    let fixture = Fixture::sleeping();
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("secret-agent.yaml");
    std::fs::write(&outside, "{}").unwrap();
    let link = fixture.dir.path().join("link.yaml");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let dangling = fixture.dir.path().join("dangling.yaml");
    std::os::unix::fs::symlink("/no/such/target.yaml", &dangling).unwrap();
    let text = fixture.config("agent.txt");
    let climbing = fixture.dir.path().join("../x.yaml");

    let not_inside = refused("config_path is outside the spawn config dir");
    let not_yaml = refused("config_path must be a .yaml or .yml file");
    for (path, expected) in [
        (outside.as_path(), &not_inside),
        (&climbing, &not_inside),
        (Path::new("/etc/passwd"), &not_yaml),
        (Path::new(""), &not_yaml),
        (Path::new(&text), &not_yaml),
    ] {
        let path = path.to_str().unwrap();
        assert_eq!(fixture.post(&spawn_target(path), "").await, *expected);
        assert_eq!(
            fixture.post("/swarm/spawn-batch", &batch(path)).await,
            *expected
        );
    }
    for link in [link, dangling] {
        let answer = fixture
            .post(&spawn_target(link.to_str().unwrap()), "")
            .await;
        assert_eq!(answer, not_inside, "symlinks must not lead out");
    }
}

/// What was checked is what runs, even if the path is changed in between.
#[tokio::test]
async fn spawns_from_the_resolved_path() {
    let fixture = Fixture::sleeping();
    let real = std::fs::canonicalize(fixture.config("real.yaml")).unwrap();
    let link = fixture.dir.path().join("link.yaml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let (status, _) = fixture
        .post(&spawn_target(link.to_str().unwrap()), "")
        .await;
    assert_eq!(status, 200);
    let agent = fixture.agent("agent_000").unwrap();
    assert_eq!(agent.config.as_deref(), real.to_str());
}

#[tokio::test]
async fn without_a_sandbox_nothing_is_spawned() {
    let fixture = Fixture::with(|config, _| config.spawn_config_dir.clear());
    let answer = fixture.post(&spawn_target("/x/agent.yaml"), "").await;
    let error = "config dir is not configured; refusing to spawn from an unrestricted path";
    assert_eq!(answer, refused(error));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().display().to_string();
    let fixture = Fixture::with(|config, options| {
        config.spawn_config_dir.clear();
        options.environment = environment(&[("UTERM_CONFIG_DIR", &path)]);
        options.spawn_command = command(&["true"]);
    });
    std::fs::write(dir.path().join("a.yml"), "{}").unwrap();
    let answer = fixture
        .post(&spawn_target(&format!("{path}/a.yml")), "")
        .await;
    assert_eq!(answer.0, 200, "the environment names the sandbox");
}

#[tokio::test]
async fn a_failed_spawn_is_logged_and_not_explained() {
    let missing = "/no/such/worker-binary";
    let fixture = Fixture::running(command(&[missing]));
    let config = fixture.config("agent.yaml");
    capture::take();
    let target = format!("{}&agent_id=agent_007", spawn_target(&config));
    assert_eq!(fixture.post(&target, "").await, refused(SPAWN_FAILED));
    let log = capture::take();
    assert!(
        log.contains("swarm_spawn_failed") && !log.contains("agent_007"),
        "{log}"
    );
    assert!(!log.contains(missing) && !log.contains(&config), "{log}");

    // It passed the sandbox but is not there.
    let gone = fixture.dir.path().join("gone.yaml");
    let answer = fixture
        .post(&spawn_target(gone.to_str().unwrap()), "")
        .await;
    assert_eq!(answer, refused(SPAWN_FAILED));
    assert!(capture::take().contains("swarm_spawn_failed"));

    // An id that would write outside the log directory.
    let target = format!("{}&agent_id=..%2F..%2Fescape", spawn_target(&config));
    assert_eq!(fixture.post(&target, "").await, refused(SPAWN_FAILED));
    assert!(capture::take().contains("swarm_spawn_failed"));

    let full = Fixture::with(|config, _| config.max_agents = 0);
    let config = full.config("agent.yaml");
    assert_eq!(
        full.post(&spawn_target(&config), "").await,
        refused(SPAWN_FAILED)
    );
    assert!(capture::take().contains("swarm_spawn_failed"));
}

#[tokio::test]
async fn a_batch_is_spawned() {
    let fixture = Fixture::sleeping();
    let config = fixture.config("agent.yaml");
    let body = json!({"config_paths": [config, config, config], "group_size": 2, "group_delay": 0});
    let answer = fixture.post("/swarm/spawn-batch", &body.to_string()).await;
    let expected = json!({
        "status": "spawning", "total_agents": 3, "group_size": 2, "group_delay": 0.0,
        "total_groups": 2, "estimated_time_seconds": 0.0, "desired_agents": 3,
    });
    assert_eq!(answer, (200, expected));
    fixture.wait_for_launches().await;
    assert_eq!(lock(&fixture.fleet).processes.len(), 3);
    let (_, killed) = fixture.post("/swarm/kill-all", "").await;
    assert_eq!(killed["count"], 3);
}

#[tokio::test]
async fn a_bad_batch_is_refused() {
    let fixture = Fixture::with(|config, _| config.max_agents = 1);
    let config = fixture.config("agent.yaml");
    for (body, error) in [
        ("{not json".to_owned(), "invalid request body"),
        (
            r#"{"config_paths": []}"#.to_owned(),
            "config_paths must not be empty",
        ),
        (
            json!({"config_paths": [config], "group_size": 0}).to_string(),
            "group_size must be > 0",
        ),
        (
            json!({"config_paths": [config], "group_delay": -1}).to_string(),
            "group_delay must be >= 0",
        ),
        (
            json!({"config_paths": [config, config]}).to_string(),
            "config_paths must not exceed max agents (1)",
        ),
    ] {
        let answer = fixture.post("/swarm/spawn-batch", &body).await;
        assert_eq!(answer, (422, json!({"error": error})));
    }
    assert!(lock(&fixture.fleet).agents.is_empty());
}
