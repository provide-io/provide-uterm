// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starting and stopping worker processes.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::task::JoinSet;

use super::auth::derive_agent_token;
use super::core::{AgentManager, Fleet};
use super::handle::{GroupSignal, ManagedProcess, ProcessHandle};
use super::models::{AgentStatus, Object};
use super::monitor::RespawnBackoff;
use super::sandbox::is_valid_agent_id;
use super::{lock, log};
use crate::pycompat::str_repr;

/// How long a worker has to exit after `SIGTERM`.
pub(super) const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for a killed worker to be reaped.
const KILL_TIMEOUT: Duration = Duration::from_secs(1);
/// A worker log is rotated at the next spawn once it exceeds this size.
pub(super) const WORKER_LOG_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Largest worker config read.
const MAX_WORKER_CONFIG_BYTES: u64 = 1024 * 1024;
/// Highest index an `agent_NNN` id may carry. Ids past it are not indexed,
/// so a worker cannot push the allocator to the end of its range.
const MAX_AGENT_INDEX: u64 = 999_999_999;
const DEFAULT_LOG_DIR: &str = "logs/workers";
const DEFAULT_WORKER_TYPE: &str = "default";

/// Variables every worker inherits, besides those under the prefix.
const WORKER_ENV_PASSTHROUGH: [&str; 22] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TMPDIR",
    "TMP",
    "TEMP",
    "PYTHONPATH",
    "PYTHONHOME",
    "VIRTUAL_ENV",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "COMSPEC",
    "WINDIR",
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
];

/// Builds a worker's argv from its module, config path and agent id.
pub type SpawnCommand = Arc<dyn Fn(&str, &str, &str) -> Vec<String> + Send + Sync>;

/// `python3 -m <module> --config <path> --agent-id <id>`.
#[must_use]
pub fn default_spawn_command(module: &str, config_path: &str, agent_id: &str) -> Vec<String> {
    [
        "python3",
        "-m",
        module,
        "--config",
        config_path,
        "--agent-id",
        agent_id,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// A kind of worker that configs may name.
pub trait WorkerRegistryEntry: Send + Sync {
    /// The Python module the worker runs.
    fn worker_module(&self) -> &str;
    /// Adds to the environment of a worker about to start.
    fn configure_worker_env(
        &self,
        env: &mut BTreeMap<String, String>,
        agent: &AgentStatus,
        raw_config: &Object,
    );
}

/// Why an agent was not started.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// The id is not `[A-Za-z0-9_][A-Za-z0-9_-]{0,127}`.
    #[error("Invalid agent id")]
    InvalidAgentId,
    /// The fleet is full.
    #[error("Max agents ({0}) reached")]
    MaxAgents(usize),
    /// The agent has a live process, or one being started.
    #[error("Agent {0} is already running")]
    AlreadyRunning(String),
    /// It was to be started for having waited, and does not wait any more.
    #[error("Agent {0} is not queued any more")]
    NotQueued(String),
    /// The manager is shutting down.
    #[error("Manager is shutting down")]
    Closing,
    /// The config file does not exist.
    #[error("Config not found: {0}")]
    ConfigNotFound(String),
    /// The policy gate said no.
    #[error("Spawn rejected by policy for agent {0}")]
    Rejected(String),
    /// The config names a worker type nobody registered.
    #[error("Unknown worker_type {worker_type} in {config_path}. Registered: [{registered}]")]
    UnknownWorkerType {
        /// The type, quoted.
        worker_type: String,
        /// The config naming it.
        config_path: String,
        /// The types there are.
        registered: String,
    },
    /// The process could not be started.
    #[error("Failed to spawn agent: {0}")]
    Launch(#[from] io::Error),
}

/// What the supervisor remembers between passes.
pub(super) struct Supervisor {
    /// Launches in the background, ended by `cancel_spawn`.
    pub(super) launches: Mutex<JoinSet<()>>,
    /// Told whenever an agent is not being started any more.
    settled: Notify,
    pub(super) queued_since: Mutex<BTreeMap<String, f64>>,
    pub(super) backoff: Mutex<RespawnBackoff>,
    pub(super) naming: Mutex<Naming>,
    next_agent_index: Mutex<u64>,
    pub(super) last_spawn_config: Mutex<Option<String>>,
}

/// How workers of the current batch are to name themselves.
pub(super) struct Naming {
    pub(super) style: String,
    pub(super) base: String,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self {
            launches: Mutex::default(),
            settled: Notify::new(),
            queued_since: Mutex::default(),
            backoff: Mutex::default(),
            naming: Mutex::new(Naming {
                style: "random".to_owned(),
                base: String::new(),
            }),
            next_agent_index: Mutex::default(),
            last_spawn_config: Mutex::default(),
        }
    }
}

/// The index in an `agent_NNN` id, if it is one.
#[must_use]
pub fn parse_agent_index(agent_id: &str) -> Option<u64> {
    let digits = agent_id.trim().strip_prefix("agent_")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&i| i <= MAX_AGENT_INDEX)
}

pub(super) fn agent_id_at(index: u64) -> String {
    format!("agent_{index:03}")
}

/// Reads a worker config: its `worker_type` (or `"default"`) and the whole
/// document. A document that is not a YAML mapping is treated as empty.
///
/// # Errors
///
/// When the text is not YAML.
pub fn parse_worker_config(text: &str) -> Result<(String, Object), serde_saphyr::Error> {
    let raw = match serde_saphyr::from_str(text)? {
        Value::Object(raw) => raw,
        _ => Object::new(),
    };
    let worker_type = match raw.get("worker_type") {
        Some(Value::String(name)) if !name.is_empty() => name.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => "True".to_owned(),
        _ => DEFAULT_WORKER_TYPE.to_owned(),
    };
    Ok((worker_type, raw))
}

fn read_worker_config(path: &str) -> Result<(String, Object), String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut text = String::new();
    file.take(MAX_WORKER_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_WORKER_CONFIG_BYTES {
        return Err("worker config is too large".to_owned());
    }
    // The parser's message quotes the document, which may hold credentials.
    parse_worker_config(&text).map_err(|_| "worker config is not valid YAML".to_owned())
}

/// Holds an agent id, and its place in the fleet, while it is being started.
struct Reservation<'a> {
    manager: &'a AgentManager,
    agent_id: &'a str,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        lock(&self.manager.fleet).spawning.remove(self.agent_id);
        self.manager.supervisor.settled.notify_waiters();
    }
}

impl AgentManager {
    /// Moves the next index past every known id and returns it.
    pub fn sync_next_agent_index(&self) -> u64 {
        let highest = {
            let fleet = lock(&self.fleet);
            let ids = fleet.agents.keys().chain(fleet.processes.keys());
            ids.filter_map(|id| parse_agent_index(id)).max()
        };
        let mut next = lock(&self.supervisor.next_agent_index);
        *next = (*next).max(highest.map_or(0, |i| i + 1));
        *next
    }

    /// Moves the next index past an id chosen by the caller.
    pub fn note_agent_id(&self, agent_id: &str) {
        if let Some(index) = parse_agent_index(agent_id) {
            let mut next = lock(&self.supervisor.next_agent_index);
            *next = (*next).max(index + 1);
        }
    }

    /// An `agent_NNN` id nobody has.
    pub fn allocate_agent_id(&self) -> String {
        agent_id_at(self.allocate_agent_indexes(1))
    }

    /// Claims `count` consecutive indexes and returns the first.
    pub(super) fn allocate_agent_indexes(&self, count: usize) -> u64 {
        self.sync_next_agent_index();
        let mut next = lock(&self.supervisor.next_agent_index);
        let first = *next;
        *next = first.saturating_add(count as u64);
        first
    }

    pub(super) fn registry_entry(
        &self,
        worker_type: &str,
        config_path: &str,
    ) -> Result<&Arc<dyn WorkerRegistryEntry>, SpawnError> {
        let registry = &self.options.worker_registry;
        let sole = || {
            let only = registry.len() == 1 && worker_type == DEFAULT_WORKER_TYPE;
            registry.values().next().filter(|_| only)
        };
        registry.get(worker_type).or_else(sole).ok_or_else(|| {
            let registered: Vec<String> = registry.keys().map(|k| str_repr(k)).collect();
            SpawnError::UnknownWorkerType {
                worker_type: str_repr(worker_type),
                config_path: config_path.to_owned(),
                registered: registered.join(", "),
            }
        })
    }

    /// The environment of a worker: the allowlisted variables, its own
    /// down-scoped token, and whatever its registry entry adds.
    pub(super) fn build_worker_env(
        &self,
        agent: Option<&AgentStatus>,
        entry: Option<&dyn WorkerRegistryEntry>,
        raw_config: &Object,
        agent_id: &str,
    ) -> BTreeMap<String, String> {
        let prefix = &self.config.worker_env_prefix;
        let mut env = self.options.environment.vars();
        env.retain(|name, _| {
            WORKER_ENV_PASSTHROUGH.contains(&name.as_str()) || name.starts_with(prefix)
        });
        self.scope_worker_tokens(&mut env, agent_id);
        {
            let naming = lock(&self.supervisor.naming);
            for (name, value) in [("NAME_STYLE", &naming.style), ("NAME_BASE", &naming.base)] {
                if !value.is_empty() {
                    env.insert(format!("{prefix}{name}"), value.clone());
                }
            }
        }
        if let (Some(agent), Some(entry)) = (agent, entry) {
            entry.configure_worker_env(&mut env, agent, raw_config);
        }
        env
    }

    /// Replaces the operator token in a worker's environment with one bound
    /// to `agent_id`, when there is a fleet secret to derive it from, and
    /// removes the secret itself in every case.
    pub fn scope_worker_tokens(&self, env: &mut BTreeMap<String, String>, agent_id: &str) {
        let worker_var = self.config.worker_token_var();
        let secret = self.options.environment.get(worker_var);
        if !secret.is_empty() {
            env.insert(
                self.config.auth_token_env_var.clone(),
                derive_agent_token(&secret, agent_id),
            );
        }
        env.remove(worker_var);
    }

    /// Runs `then` on the fleet while the agent given, or none at all, is being
    /// started, and waits until that is so.
    pub(super) async fn once_settled<T>(
        &self,
        agent_id: Option<&str>,
        then: impl FnOnce(&mut Fleet) -> T,
    ) -> T {
        loop {
            // Asked for first, so that nothing that ends meanwhile is missed.
            let settled = self.supervisor.settled.notified();
            {
                let mut fleet = lock(&self.fleet);
                let busy =
                    agent_id.map_or(!fleet.spawning.is_empty(), |id| fleet.spawning.contains(id));
                if !busy {
                    return then(&mut fleet);
                }
            }
            settled.await;
        }
    }

    /// Claims `agent_id` for a new process, `waiting` if only for an agent that
    /// is still queued.
    fn reserve<'a>(
        &'a self,
        agent_id: &'a str,
        waiting: bool,
    ) -> Result<Reservation<'a>, SpawnError> {
        let mut fleet = lock(&self.fleet);
        if fleet.closing {
            return Err(SpawnError::Closing);
        }
        let is_queued = fleet
            .agents
            .get(agent_id)
            .is_some_and(AgentStatus::is_queued);
        if waiting && !is_queued {
            return Err(SpawnError::NotQueued(agent_id.to_owned()));
        }
        // A second process under one id would orphan the first: the registry
        // holds one handle per agent.
        let live = fleet
            .processes
            .get(agent_id)
            .is_some_and(|p| p.poll().is_none());
        if live || fleet.spawning.contains(agent_id) {
            return Err(SpawnError::AlreadyRunning(agent_id.to_owned()));
        }
        // An agent already registered (queued, or being restarted) has its
        // place; so has one still being started.
        let arriving = fleet
            .spawning
            .iter()
            .filter(|id| !fleet.agents.contains_key(*id))
            .count();
        let max = self.config.max_agents;
        if !fleet.agents.contains_key(agent_id) && fleet.agents.len() + arriving >= max {
            return Err(SpawnError::MaxAgents(max));
        }
        fleet.spawning.insert(agent_id.to_owned());
        Ok(Reservation {
            manager: self,
            agent_id,
        })
    }

    /// Starts a worker for `agent_id` from `config_path`, which the caller
    /// has checked against the sandbox.
    ///
    /// # Errors
    ///
    /// [`SpawnError`] saying why nothing was started.
    pub async fn spawn_agent(&self, config_path: &str, agent_id: &str) -> Result<(), SpawnError> {
        self.start_agent(config_path, agent_id, false).await
    }

    /// Starts a worker, `waiting` if only for an agent that is still queued.
    pub(super) async fn start_agent(
        &self,
        config_path: &str,
        agent_id: &str,
        waiting: bool,
    ) -> Result<(), SpawnError> {
        if !is_valid_agent_id(agent_id) {
            return Err(SpawnError::InvalidAgentId);
        }
        self.note_agent_id(agent_id);
        let _reservation = self.reserve(agent_id, waiting)?;
        if !Path::new(config_path).exists() {
            return Err(SpawnError::ConfigNotFound(config_path.to_owned()));
        }
        log::info(
            "spawning_agent",
            json!({"agent_id": agent_id, "config_path": config_path}),
        );
        let (worker_type, raw) = read_worker_config(config_path).unwrap_or_else(|error| {
            log::warn(
                "worker_type_read_failed",
                json!({"config_path": config_path, "error": error}),
            );
            (DEFAULT_WORKER_TYPE.to_owned(), Object::new())
        });
        let gate = &self.options.policy_gate;
        if !gate.intercept_spawn(agent_id, config_path, &raw).await {
            log::warn(
                "agent_spawn_rejected_by_policy",
                json!({"agent_id": agent_id}),
            );
            return Err(SpawnError::Rejected(agent_id.to_owned()));
        }

        // Nothing below awaits, so the process cannot be started and then
        // lost to a cancelled caller.
        let process = self
            .launch(config_path, agent_id, &worker_type, &raw)
            .inspect_err(|error| {
                log::error(
                    "agent_spawn_failed",
                    json!({"agent_id": agent_id, "error": error.to_string()}),
                );
            })?;
        let pid = process.pid();
        self.register_process(config_path, agent_id, process)?;
        *lock(&self.supervisor.last_spawn_config) = Some(config_path.to_owned());
        log::info(
            "terminal.agent.spawned",
            json!({"agent_id": agent_id, "pid": pid, "worker_type": worker_type}),
        );
        self.broadcast_status();
        Ok(())
    }

    fn launch(
        &self,
        config_path: &str,
        agent_id: &str,
        worker_type: &str,
        raw: &Object,
    ) -> Result<ManagedProcess, SpawnError> {
        let entry = self.registry_entry(worker_type, config_path)?;
        let argv = (self.options.spawn_command)(entry.worker_module(), config_path, agent_id);
        let agent = lock(&self.fleet).agents.get(agent_id).cloned();
        let env = self.build_worker_env(agent.as_ref(), Some(entry.as_ref()), raw, agent_id);
        Ok(self.spawn_process(agent_id, &argv, &env)?)
    }

    fn register_process(
        &self,
        config_path: &str,
        agent_id: &str,
        process: ManagedProcess,
    ) -> Result<(), SpawnError> {
        let now = self.now();
        let mut fleet = lock(&self.fleet);
        if fleet.closing {
            // Dropping the handle kills the group.
            return Err(SpawnError::Closing);
        }
        let agent = fleet
            .agents
            .entry(agent_id.to_owned())
            .or_insert_with_key(|id| AgentStatus::new(id));
        // What a restart starts it from again.
        agent.config = Some(config_path.to_owned());
        agent.pid = Some(i64::from(process.pid()));
        "running".clone_into(&mut agent.state);
        agent.last_update_time = now;
        agent.started_at = Some(now);
        // How the process before it ended says nothing about this one.
        agent.stopped_at = None;
        agent.completed_at = None;
        agent.exit_reason = None;
        agent.error_message = None;
        agent.error_type = None;
        agent.error_timestamp = None;
        fleet
            .processes
            .insert(agent_id.to_owned(), Arc::new(process));
        Ok(())
    }

    pub(super) fn log_dir(&self) -> PathBuf {
        PathBuf::from(match self.config.log_dir.as_str() {
            "" => DEFAULT_LOG_DIR,
            dir => dir,
        })
    }

    /// Starts `argv`, its output going to the agent's log file.
    pub(super) fn spawn_process(
        &self,
        agent_id: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<ManagedProcess> {
        let (program, arguments) = argv
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty spawn command"))?;
        let log_dir = self.log_dir();
        fs::create_dir_all(&log_dir)?;
        let log_path = log_dir.join(format!("{agent_id}.log"));
        let oversized =
            fs::metadata(&log_path).is_ok_and(|m| m.is_file() && m.len() > WORKER_LOG_MAX_BYTES);
        if oversized {
            // Best effort: on failure the log is truncated below instead.
            let _ = fs::rename(&log_path, log_dir.join(format!("{agent_id}.log.prev")));
        }
        let output = fs::File::create(&log_path)?;
        let errors = output.try_clone()?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors);
        ManagedProcess::spawn(command)
    }

    /// Stops a process group: `SIGTERM`, then `SIGKILL` if the leader has not
    /// exited in time, then whatever the leader left behind.
    pub(super) async fn stop_process(
        &self,
        agent_id: &str,
        process: &dyn ProcessHandle,
        timeout: Duration,
    ) {
        if process.poll().is_some() {
            return;
        }
        // A refused signal means the process is already going; the waits
        // below find out.
        let _ = process.signal_group(GroupSignal::Terminate);
        let terminated = process.wait_exit(timeout).await.is_ok();
        if !terminated {
            let _ = process.signal_group(GroupSignal::Kill);
            let _ = process.wait_exit(KILL_TIMEOUT).await;
        }
        process.finish_group().await;
        let fields = json!({"agent_id": agent_id});
        if terminated {
            log::info("agent_terminated", fields);
        } else {
            log::warn("agent_force_killed", fields);
        }
    }

    /// Stops an agent's process and marks the agent stopped.
    ///
    /// Only processes this manager started are signalled. An agent without
    /// one has either exited, so that its pid may by now be anyone's, or was
    /// registered from outside, so that its pid is only what a worker claimed.
    pub async fn kill_agent(&self, agent_id: &str) {
        log::info("terminal.agent.killed", json!({"agent_id": agent_id}));
        self.cancel_restarts(Some(agent_id)).await;
        let process = self
            .once_settled(Some(agent_id), |fleet| {
                fleet.processes.get(agent_id).cloned()
            })
            .await;
        if let Some(process) = &process {
            self.stop_process(agent_id, process.as_ref(), STOP_TIMEOUT)
                .await;
        }
        {
            let now = self.now();
            let mut fleet = lock(&self.fleet);
            if let Some(agent) = fleet.agents.get_mut(agent_id) {
                "stopped".clone_into(&mut agent.state);
                agent.stopped_at = Some(now);
            }
            // Only the process just stopped: a new one may have taken the id.
            let is_same = |current: &Arc<dyn ProcessHandle>| {
                process.as_ref().is_some_and(|p| Arc::ptr_eq(p, current))
            };
            if fleet.processes.get(agent_id).is_some_and(is_same) {
                fleet.processes.remove(agent_id);
            }
        }
        self.broadcast_status();
    }

    /// Stops several agents at once, so that one slow to exit does not hold
    /// up the others.
    pub(super) async fn kill_agents(self: &Arc<Self>, agent_ids: &[String]) {
        let mut kills = JoinSet::new();
        for id in agent_ids {
            let (manager, id) = (Arc::clone(self), id.clone());
            kills.spawn(async move { manager.kill_agent(&id).await });
        }
        while kills.join_next().await.is_some() {}
    }
}
