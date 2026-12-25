// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ported from the Go port's unit tests, on real child processes and
//! loopback sockets, plus tests of what this port adds.

mod app;
mod auth;
mod core;
mod gate;
mod models;
mod monitor;
mod process;
mod props;
mod routes;
mod routes_agent;
mod routes_spawn;
mod server;
mod swarm;
mod timeseries;
mod tools;

use std::collections::BTreeMap;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

use super::app::manager_routes;
use super::models::Object;
use super::process::SpawnCommand;
use super::{
    lock, now_unix, AgentManager, AgentStatus, BoxFuture, Environment, GroupSignal, ManagerConfig,
    ManagerOptions, ProcessHandle, WaitTimeout, WorkerRegistryEntry,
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

fn command(argv: &[&str]) -> SpawnCommand {
    let argv: Vec<String> = argv.iter().map(|&a| a.to_owned()).collect();
    Arc::new(move |_, _, _| argv.clone())
}

/// A worker running a shell script of the test's own.
fn script(script: &str) -> SpawnCommand {
    command(&["sh", "-c", script])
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

    /// Workers that would outlive the test.
    fn sleeping() -> Self {
        Self::running(command(&["sleep", "30"]))
    }

    fn running(spawn_command: SpawnCommand) -> Self {
        Self::with(|_, options| options.spawn_command = spawn_command)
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

    /// Writes a worker config into the sandbox.
    fn config(&self, name: &str) -> String {
        self.config_with(name, r#"{"worker_type": "default"}"#)
    }

    fn config_with(&self, name: &str, text: &str) -> String {
        let path = self.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    fn add(&self, id: &str, state: &str) {
        self.insert(AgentStatus {
            state: state.to_owned(),
            ..AgentStatus::new(id)
        });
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

    fn edit(&self, id: &str, f: impl FnOnce(&mut AgentStatus)) {
        f(lock(&self.fleet).agents.get_mut(id).unwrap());
    }

    fn agent(&self, id: &str) -> Option<AgentStatus> {
        lock(&self.fleet).agents.get(id).cloned()
    }

    /// An agent's state, or `""` if it is not registered.
    fn state(&self, id: &str) -> String {
        self.agent(id).map(|a| a.state).unwrap_or_default()
    }

    fn has_process(&self, id: &str) -> bool {
        lock(&self.fleet).processes.contains_key(id)
    }

    fn process(&self, id: &str) -> Arc<dyn ProcessHandle> {
        Arc::clone(&lock(&self.fleet).processes[id])
    }

    fn set_desired_raw(&self, count: usize) {
        lock(&self.fleet).desired_agents = count;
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

    async fn delete(&self, target: &str) -> (u16, Value) {
        send(self.router(), "DELETE", target, "").await
    }
}

fn request(method: &str, target: &str, body: &str) -> Request<Body> {
    let builder = Request::builder().method(method).uri(target);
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

/// Polls `condition` until it holds, failing after ten seconds.
async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Whether a process or process group (a negative id) still exists.
fn is_alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

/// A scripted process: `exit` is its exit code, `timeouts` how many waits
/// time out before one succeeds.
#[derive(Default)]
struct FakeProcess {
    exit: Option<i32>,
    timeouts: Mutex<usize>,
    signals: Mutex<Vec<GroupSignal>>,
}

impl ProcessHandle for FakeProcess {
    fn pid(&self) -> i32 {
        4242
    }

    fn poll(&self) -> Option<i32> {
        self.exit
    }

    fn wait_exit(&self, _: Duration) -> BoxFuture<'_, Result<(), WaitTimeout>> {
        let mut timeouts = lock(&self.timeouts);
        let result = if *timeouts > 0 {
            *timeouts -= 1;
            Err(WaitTimeout)
        } else {
            Ok(())
        };
        Box::pin(std::future::ready(result))
    }

    fn signal_group(&self, signal: GroupSignal) -> std::io::Result<()> {
        lock(&self.signals).push(signal);
        Ok(())
    }
}
