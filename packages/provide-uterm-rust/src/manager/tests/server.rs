// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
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

    let health = "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let answer = exchange(address, health).await;
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    assert!(answer.ends_with(r#"{"status":"ok"}"#), "{answer}");
    let answer = exchange(address, "not http at all\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");

    let agent = agent.display();
    let spawn = format!(
        "POST /swarm/spawn?config_path={agent} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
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
async fn a_name_to_listen_on_is_its_ipv4_address() {
    let dir = tempfile::tempdir().unwrap();
    let config = ManagerConfig {
        host: "localhost".to_owned(),
        port: 0,
        ..config_in(dir.path())
    };
    let (ready, address) = oneshot::channel();
    let ready = move |address| ready.send(address).unwrap();
    let served = run_until(config, options(&[]), std::future::ready(()), ready).await;
    served.unwrap();
    assert!(address.await.unwrap().is_ipv4());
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

#[tokio::test]
async fn a_client_that_is_done_sending_is_still_answered() {
    let slow = axum::routing::get(|| async {
        // Long enough for the end of the request to be seen first.
        tokio::time::sleep(Duration::from_millis(50)).await;
        "done"
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let router = axum::Router::new().route("/slow", slow);
    let serving = tokio::spawn(crate::manager::serve(listener, router, async move {
        stopped.await.unwrap_or_default();
    }));
    let mut client = TcpStream::connect(address).await.unwrap();
    let request = b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n";
    client.write_all(request).await.unwrap();
    client.shutdown().await.unwrap();
    let mut answer = String::new();
    let read = client.read_to_string(&mut answer);
    let read = tokio::time::timeout(Duration::from_secs(20), read).await;
    read.expect("in time").unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer:?}");
    stop.send(()).unwrap();
    serving.await.unwrap();
}
