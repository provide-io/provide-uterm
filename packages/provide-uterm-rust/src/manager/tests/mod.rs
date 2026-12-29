// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ported from the Go port's unit tests, on real child processes and
//! loopback sockets, plus tests of what this port adds.
//!
//! The modules that start processes, or make symlinks, are Unix-only.

mod app;
mod auth;
#[cfg(unix)]
mod children;
#[cfg(unix)]
mod core;
#[cfg(unix)]
mod corpus;
mod gate;
mod models;
#[cfg(unix)]
mod monitor;
#[cfg(unix)]
mod process;
#[cfg(unix)]
mod props;
mod routes;
#[cfg(unix)]
mod routes_agent;
#[cfg(unix)]
mod routes_spawn;
#[cfg(unix)]
mod security;
#[cfg(unix)]
mod server;
mod sockets;
#[cfg(unix)]
mod swarm;
mod timeseries;
#[cfg(unix)]
mod tools;

use std::collections::BTreeMap;
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

use super::app::manager_routes;
use super::models::Object;
use super::{
    lock, AgentManager, AgentStatus, Environment, ManagerConfig, ManagerOptions,
    WorkerRegistryEntry,
};

/// A worker kind for tests: module `worker`, setting one variable.
struct Worker;

impl WorkerRegistryEntry for Worker {
    fn worker_module(&self) -> &'static str {
        "worker"
    }

    fn configure_worker_env(
        &self,
        env: &mut BTreeMap<String, String>,
        agent: &AgentStatus,
        raw_config: &Object,
    ) {
        let config = Value::Object(raw_config.clone()).to_string();
        env.insert("WORKER_AGENT".to_owned(), agent.agent_id.clone());
        env.insert("WORKER_CONFIG".to_owned(), config);
    }
}

/// A manager over a temporary directory. Dropping it kills what it started.
struct Fixture {
    manager: Arc<AgentManager>,
    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "held so the directory outlives the test")
    )]
    dir: TempDir,
}

impl Deref for Fixture {
    type Target = Arc<AgentManager>;

    fn deref(&self) -> &Self::Target {
        &self.manager
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let mut fleet = lock(&self.manager.fleet);
        fleet.closing = true;
        fleet.processes.clear();
    }
}

/// An environment with `PATH`, so that children are found, and `vars`.
fn environment(vars: &[(&str, &str)]) -> Environment {
    let path = std::env::var("PATH").unwrap();
    let vars = vars.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
    Environment::Fixed(vars.chain([("PATH".to_owned(), path)]).collect())
}

fn config_in(dir: &Path) -> ManagerConfig {
    let path = |name: &str| dir.join(name).display().to_string();
    ManagerConfig {
        log_dir: path("workers"),
        timeseries_dir: path("metrics"),
        state_file: path("state.json"),
        spawn_config_dir: dir.display().to_string(),
        ..ManagerConfig::default()
    }
}

impl Fixture {
    fn new() -> Self {
        Self::with(|_, _| ())
    }

    fn with(adjust: impl FnOnce(&mut ManagerConfig, &mut ManagerOptions)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(dir.path());
        let mut options = ManagerOptions {
            environment: environment(&[]),
            worker_registry: BTreeMap::from([(
                "default".to_owned(),
                Arc::new(Worker) as Arc<dyn WorkerRegistryEntry>,
            )]),
            ..ManagerOptions::default()
        };
        adjust(&mut config, &mut options);
        let manager = AgentManager::new(config, options);
        Self { manager, dir }
    }

    fn insert(&self, agent: AgentStatus) {
        let mut fleet = lock(&self.fleet);
        fleet.agents.insert(agent.agent_id.clone(), agent);
    }

    /// A running agent an operator can drive.
    fn seed(&self, id: &str) {
        self.insert(AgentStatus {
            state: "running".to_owned(),
            session_id: Some(format!("sess-{id}")),
            config: Some("mcp://x".to_owned()),
            ..AgentStatus::new(id)
        });
    }

    fn router(&self) -> Router {
        manager_routes(Arc::clone(&self.manager))
    }

    async fn get(&self, target: &str) -> (u16, Value) {
        send(self.router(), "GET", target, "").await
    }

    async fn post(&self, target: &str, body: &str) -> (u16, Value) {
        send(self.router(), "POST", target, body).await
    }
}

fn request(method: &str, target: &str, body: &str) -> Request<Body> {
    let builder = Request::builder().method(method).uri(target);
    let builder = builder.header("host", "localhost");
    builder.body(Body::from(body.to_owned())).unwrap()
}

async fn respond(router: Router, request: Request<Body>) -> (StatusCode, Object, String) {
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().iter().map(|(name, value)| {
        let value = value.to_str().unwrap().to_owned();
        (name.as_str().to_owned(), Value::String(value))
    });
    let headers = headers.collect();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
    (status, headers, body)
}

/// Sends a request and returns the status with the JSON body.
async fn send(router: Router, method: &str, target: &str, body: &str) -> (u16, Value) {
    let (status, _, body) = respond(router, request(method, target, body)).await;
    let body = serde_json::from_str(&body).unwrap_or(Value::Null);
    (status.as_u16(), body)
}

/// Sends raw bytes and reads until the server closes the connection.
async fn exchange(address: std::net::SocketAddr, bytes: &str) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream.write_all(bytes.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}
