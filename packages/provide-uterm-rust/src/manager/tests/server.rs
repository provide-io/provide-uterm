// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use super::children::{command, is_alive};
use super::*;
use crate::manager::{run_until, RunError};

fn options(argv: &[&str]) -> ManagerOptions {
    ManagerOptions {
        environment: environment(&[]),
        worker_registry: BTreeMap::from([(
            "default".to_owned(),
            Arc::new(Worker) as Arc<dyn WorkerRegistryEntry>,
        )]),
        spawn_command: command(argv),
        ..ManagerOptions::default()
    }
}

/// Sends raw bytes and reads until the server closes the connection.
async fn exchange(address: SocketAddr, bytes: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(bytes.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn serves_until_stopped_and_leaves_no_worker_behind() {
    let dir = tempfile::tempdir().unwrap();
    let config = ManagerConfig {
        port: 0,
        ..config_in(dir.path())
    };
    let agent = dir.path().join("agent.yaml");
    std::fs::write(&agent, "{}").unwrap();
    let state_file = config.state_file.clone();
    let (stop, stopped) = oneshot::channel::<()>();
    let (ready, address) = oneshot::channel();
    let server = tokio::spawn(run_until(
        config,
        options(&["sleep", "30"]),
        async move { stopped.await.unwrap_or_default() },
        move |address| ready.send(address).unwrap(),
    ));
    let address = address.await.unwrap();

    let health = "GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
    let answer = exchange(address, health).await;
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    assert!(answer.ends_with(r#"{"status":"ok"}"#), "{answer}");
    let answer = exchange(address, "not http at all\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");

    let agent = agent.display();
    let spawn = format!(
        "POST /swarm/spawn?config_path={agent} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    );
    let answer = exchange(address, &spawn).await;
    let body: Value = serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap();
    let pid = i32::try_from(body["pid"].as_i64().unwrap()).unwrap();
    assert!(is_alive(pid));

    // An idle connection must not hold up the shutdown.
    let idle = TcpStream::connect(address).await.unwrap();
    stop.send(()).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(20), server).await;
    ended.expect("it must stop").unwrap().unwrap();
    drop(idle);
    assert!(!is_alive(pid));
    let state = std::fs::read_to_string(state_file).unwrap();
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["agents"]["agent_000"]["state"], "stopped");
}

#[tokio::test]
async fn reports_an_address_it_cannot_bind() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let config = ManagerConfig {
        port: taken.local_addr().unwrap().port(),
        ..config_in(dir.path())
    };
    let result = run_until(config, options(&[]), std::future::pending(), |_| ()).await;
    assert!(matches!(result, Err(RunError::Serve { .. })));
}
