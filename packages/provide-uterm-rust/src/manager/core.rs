// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The fleet registry and the operations on the fleet as a whole.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use super::config::{Environment, ManagerConfig, SAVE_INTERVAL_S, TIMESERIES_INTERVAL_S};
use super::gate::{AgentSpawnPolicyGate, NoOpSpawnPolicyGate};
use super::handle::ProcessHandle;
use super::models::{object, truncate, AgentStatus, Object, SwarmStatus};
use super::process::{default_spawn_command, SpawnCommand, Supervisor, WorkerRegistryEntry};
use super::timeseries::{TimeseriesManager, TimeseriesPlugin};
use super::{lock, log, now_unix};

/// Largest state file read back.
const MAX_STATE_BYTES: u64 = 64 * 1024 * 1024;
/// Seconds a queued agent waits before the supervisor launches it itself.
const QUEUED_LAUNCH_DELAY_S: f64 = 30.0;

/// A source of Unix time.
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

/// The client a sink served is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("status sink is closed")]
pub struct SinkError;

/// A client that is sent the swarm status whenever it changes.
pub trait StatusSink: Send + Sync {
    /// Queues `message` without blocking.
    ///
    /// # Errors
    ///
    /// When the client is gone; the sink is then dropped.
    fn send_text(&self, message: &str) -> Result<(), SinkError>;
}

/// Identifies a registered [`StatusSink`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SinkId(u64);

/// Everything an [`AgentManager`] is built with besides its configuration.
pub struct ManagerOptions {
    /// Worker kinds that configs may name.
    pub worker_registry: BTreeMap<String, Arc<dyn WorkerRegistryEntry>>,
    /// Shapes the timeseries, if anything does.
    pub timeseries_plugin: Option<Arc<dyn TimeseriesPlugin>>,
    /// Decides whether a spawn may proceed.
    pub policy_gate: Arc<dyn AgentSpawnPolicyGate>,
    /// Where environment variables come from.
    pub environment: Environment,
    /// Builds the argv of a worker.
    pub spawn_command: SpawnCommand,
    /// Seconds a queued agent waits before the supervisor launches it.
    pub queued_launch_delay_s: f64,
    /// The wall clock.
    pub clock: Clock,
}

impl Default for ManagerOptions {
    fn default() -> Self {
        Self {
            worker_registry: BTreeMap::new(),
            timeseries_plugin: None,
            policy_gate: Arc::new(NoOpSpawnPolicyGate),
            environment: Environment::Process,
            spawn_command: Arc::new(default_spawn_command),
            queued_launch_delay_s: QUEUED_LAUNCH_DELAY_S,
            clock: Arc::new(now_unix),
        }
    }
}

/// The registry, guarded as a unit.
#[derive(Default)]
pub(super) struct Fleet {
    pub(super) agents: BTreeMap<String, AgentStatus>,
    pub(super) processes: BTreeMap<String, Arc<dyn ProcessHandle>>,
    pub(super) desired_agents: usize,
    pub(super) swarm_paused: bool,
    pub(super) bust_respawn: bool,
    /// Ids whose process is being started; each holds a place in the fleet.
    pub(super) spawning: HashSet<String>,
    /// What waits for an agent to end, to start it again.
    pub(super) restarting: HashMap<String, JoinHandle<()>>,
    /// The manager is shutting down and must not start anything.
    pub(super) closing: bool,
}

impl Fleet {
    /// Whether an agent is being started, or will be once it has ended.
    pub(super) fn is_coming(&self, agent_id: &str) -> bool {
        self.spawning.contains(agent_id) || self.restarting.contains_key(agent_id)
    }

    /// Whether an agent has finished for good.
    pub(super) fn has_finished(&self, agent: &AgentStatus) -> bool {
        agent.is_terminal() && !self.is_coming(&agent.agent_id)
    }
}

#[derive(Default)]
struct Sinks {
    next_id: u64,
    clients: BTreeMap<SinkId, Arc<dyn StatusSink>>,
}

/// Coordinates a fleet of worker processes.
pub struct AgentManager {
    pub(super) config: ManagerConfig,
    pub(super) options: ManagerOptions,
    pub(super) fleet: Mutex<Fleet>,
    pub(super) supervisor: Supervisor,
    timeseries: TimeseriesManager,
    sinks: Mutex<Sinks>,
    /// How many tools hold a socket open for as long as they use the manager.
    mcp_clients: watch::Sender<usize>,
    /// Whether its sockets are to end.
    leaving: watch::Sender<bool>,
    start_time: f64,
}

/// Completes once `stop` turns true or its sender is gone.
pub(super) async fn cancelled(stop: &mut watch::Receiver<bool>) {
    // An error means the sender is gone, which also means stop.
    let _ = stop.wait_for(|&stopped| stopped).await;
}

impl AgentManager {
    /// Builds a manager. It supervises nothing until
    /// [`Self::start_background`].
    #[must_use]
    pub fn new(config: ManagerConfig, options: ManagerOptions) -> Arc<Self> {
        let interval = match config.timeseries_interval_s {
            0 => TIMESERIES_INTERVAL_S,
            interval => interval,
        };
        let timeseries = TimeseriesManager::new(
            &config.timeseries_dir,
            interval,
            options.timeseries_plugin.clone(),
            Arc::clone(&options.clock),
        );
        Arc::new(Self {
            start_time: (options.clock)(),
            supervisor: Supervisor::default(),
            fleet: Mutex::default(),
            sinks: Mutex::default(),
            mcp_clients: watch::Sender::new(0),
            leaving: watch::Sender::new(false),
            timeseries,
            config,
            options,
        })
    }

    /// The configuration in force.
    #[must_use]
    pub fn config(&self) -> &ManagerConfig {
        &self.config
    }

    /// The recorded samples.
    #[must_use]
    pub fn timeseries(&self) -> &TimeseriesManager {
        &self.timeseries
    }

    pub(super) fn now(&self) -> f64 {
        (self.options.clock)()
    }

    /// Has nobody wanted any more, and nobody come back that was to restart.
    async fn want_nobody(&self) {
        lock(&self.fleet).desired_agents = 0;
        self.cancel_restarts(None).await;
        self.cancel_spawn().await;
    }

    /// Cancels pending spawns and stops every process. They stay that way: no
    /// agent is wanted any more.
    pub async fn kill_all(self: &Arc<Self>) -> Object {
        self.want_nobody().await;
        let ids: Vec<String> = lock(&self.fleet).processes.keys().cloned().collect();
        self.kill_agents(&ids).await;
        object! {"count": ids.len(), "killed": ids}
    }

    /// Stops every process and forgets every agent.
    pub async fn clear_swarm(self: &Arc<Self>) -> Object {
        self.want_nobody().await;
        let ids: Vec<String> = lock(&self.fleet).processes.keys().cloned().collect();
        self.kill_agents(&ids).await;
        let (count, leftover) = {
            let mut fleet = lock(&self.fleet);
            let agents = std::mem::take(&mut fleet.agents);
            // Dropping a handle kills its group, so one started since the
            // list was taken does not survive.
            (agents.len(), std::mem::take(&mut fleet.processes))
        };
        drop(leftover);
        self.broadcast_status();
        object! {"cleared": count}
    }

    /// Removes the agents that have finished, stopping any process left.
    pub async fn prune_dead(self: &Arc<Self>) -> Object {
        let (dead, with_process) = {
            let fleet = lock(&self.fleet);
            let dead: Vec<String> = fleet
                .agents
                .values()
                .filter(|a| fleet.has_finished(a))
                .map(|a| a.agent_id.clone())
                .collect();
            let with_process: Vec<String> = dead
                .iter()
                .filter(|id| fleet.processes.contains_key(*id))
                .cloned()
                .collect();
            (dead, with_process)
        };
        self.kill_agents(&with_process).await;
        let remaining = {
            let mut fleet = lock(&self.fleet);
            for id in &dead {
                fleet.agents.remove(id);
            }
            fleet.agents.len()
        };
        self.broadcast_status();
        object! {"pruned": dead.len(), "remaining": remaining}
    }

    /// Pauses the swarm and every agent at work.
    pub fn pause_swarm(&self) -> Object {
        let affected = {
            let mut fleet = lock(&self.fleet);
            fleet.swarm_paused = true;
            for agent in fleet.agents.values_mut().filter(|a| a.is_running()) {
                agent.paused = true;
            }
            fleet.agents.values().filter(|a| a.paused).count()
        };
        self.broadcast_status();
        object! {"paused": true, "affected": affected}
    }

    /// Resumes the swarm and every paused agent.
    pub fn resume_swarm(&self) -> Object {
        let resumed = {
            let mut fleet = lock(&self.fleet);
            fleet.swarm_paused = false;
            let paused = fleet.agents.values_mut().filter(|a| a.paused);
            paused.map(|agent| agent.paused = false).count()
        };
        self.broadcast_status();
        object! {"paused": false, "resumed": resumed}
    }

    /// A snapshot of the fleet, taken under the lock.
    #[must_use]
    pub fn swarm_status(&self) -> SwarmStatus {
        let mut status = SwarmStatus {
            uptime_seconds: self.now() - self.start_time,
            timeseries_file: Some(self.timeseries.path().display().to_string()),
            timeseries_interval_seconds: self.timeseries.interval_s(),
            timeseries_samples: self.timeseries.samples(),
            ..SwarmStatus::default()
        };
        let fleet = lock(&self.fleet);
        for agent in fleet.agents.values() {
            match agent.state.as_str() {
                "running" | "recovering" => status.running += 1,
                "blocked" => {
                    status.running += 1;
                    status.errors += 1;
                }
                "completed" => status.completed += 1,
                "error" | "disconnected" => status.errors += 1,
                "stopped" => status.stopped += 1,
                _ => {}
            }
        }
        status.total_agents = fleet.agents.len();
        status.swarm_paused = fleet.swarm_paused;
        status.bust_respawn = fleet.bust_respawn;
        status.desired_agents = fleet.desired_agents;
        status.agents = fleet.agents.values().cloned().collect();
        status
    }

    /// Sends `sink` every status change from now on.
    pub fn register_sink(&self, sink: Arc<dyn StatusSink>) -> SinkId {
        let mut sinks = lock(&self.sinks);
        let id = SinkId(sinks.next_id);
        sinks.next_id += 1;
        sinks.clients.insert(id, sink);
        id
    }

    /// Stops sending to a sink. Returns whether it was still registered.
    pub fn unregister_sink(&self, id: SinkId) -> bool {
        lock(&self.sinks).clients.remove(&id).is_some()
    }

    /// Sends the current status to every sink, dropping those that fail.
    pub fn broadcast_status(&self) {
        let clients: Vec<_> = lock(&self.sinks)
            .clients
            .iter()
            .map(|(id, sink)| (*id, Arc::clone(sink)))
            .collect();
        if clients.is_empty() {
            return;
        }
        let message = Value::Object(self.swarm_status().to_map()).to_string();
        for (id, sink) in clients {
            if sink.send_text(&message).is_err() {
                self.unregister_sink(id);
            }
        }
    }

    pub(super) fn mcp_clients(&self) -> &watch::Sender<usize> {
        &self.mcp_clients
    }

    /// Turns true once the sockets are to end.
    pub(super) fn leaving(&self) -> watch::Receiver<bool> {
        self.leaving.subscribe()
    }

    /// Ends every WebSocket, and those that are still to be opened.
    pub(super) fn leave(&self) {
        self.leaving.send_replace(true);
    }

    fn has_active_agents(&self) -> bool {
        lock(&self.fleet)
            .agents
            .values()
            .any(AgentStatus::is_active)
    }

    /// Completes when nobody needs the manager any more, if it is set to stop
    /// then: the last tool has gone, no other has come for a while, and no
    /// agent is at work.
    pub(super) async fn abandoned(&self) {
        if !self.config.auto_shutdown_enabled {
            return std::future::pending().await;
        }
        let seconds = self.config.auto_shutdown_grace_s;
        let grace = Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX);
        let mut clients = self.mcp_clients.subscribe();
        loop {
            // The sender is this manager's own, so there is always a next one.
            let _ = clients.changed().await;
            while *clients.borrow_and_update() == 0 {
                if self.has_active_agents() {
                    log::info("auto_shutdown_deferred", json!({"reason": "active_agents"}));
                    break;
                }
                log::info("auto_shutdown_scheduled", json!({"grace_s": seconds}));
                tokio::select! {
                    _ = clients.changed() => {}
                    () = tokio::time::sleep(grace) => {
                        if self.has_active_agents() {
                            log::info("auto_shutdown_aborted", json!({"reason": "active_agents_during_grace"}));
                            break;
                        }
                        log::info("auto_shutdown_executing", json!({}));
                        return;
                    }
                }
            }
        }
    }

    fn state_file(&self) -> Option<PathBuf> {
        (!self.config.state_file.is_empty()).then(|| PathBuf::from(&self.config.state_file))
    }

    /// Persists the fleet, replacing the state file atomically.
    pub fn save_state(&self) {
        let Some(path) = self.state_file() else {
            return;
        };
        let state = self.snapshot_state();
        let mut temporary = path.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        let written =
            write_private(&temporary, &state).and_then(|()| fs::rename(&temporary, &path));
        if let Err(error) = written {
            log::error(
                "state_save_failed",
                json!({"error": error.to_string(), "state_file": self.config.state_file}),
            );
            // Absent when it could not be created in the first place.
            let _ = fs::remove_file(&temporary);
        }
    }

    pub(super) fn snapshot_state(&self) -> Value {
        let fleet = lock(&self.fleet);
        let agents: Object = fleet
            .agents
            .iter()
            .map(|(id, agent)| (id.clone(), Value::Object(agent.to_map())))
            .collect();
        json!({
            "timestamp": self.now(),
            "desired_agents": fleet.desired_agents,
            "swarm_paused": fleet.swarm_paused,
            "bust_respawn": fleet.bust_respawn,
            "agents": agents,
        })
    }

    /// Restores the fleet from the state file. A file that is missing or
    /// unreadable changes nothing. Agents already registered are kept, and
    /// one saved while it was at work is restored as stopped.
    pub fn load_state(&self) {
        let Some(path) = self.state_file().filter(|p| p.exists()) else {
            return;
        };
        let state = match read_state(&path) {
            Ok(state) => state,
            Err(error) => {
                log::error("state_load_failed", json!({"error": error.to_string()}));
                return;
            }
        };
        let mut fleet = lock(&self.fleet);
        if let Some(desired) = state.get("desired_agents").and_then(Value::as_f64) {
            let desired = usize::try_from(truncate(desired)).unwrap_or(0);
            fleet.desired_agents = desired.min(self.config.max_agents);
        }
        if let Some(paused) = state.get("swarm_paused").and_then(Value::as_bool) {
            fleet.swarm_paused = paused;
        }
        if let Some(bust) = state.get("bust_respawn").and_then(Value::as_bool) {
            fleet.bust_respawn = bust;
        }
        if let Some(Value::Object(agents)) = state.get("agents") {
            for (id, data) in agents {
                if let Value::Object(data) = data {
                    fleet
                        .agents
                        .entry(id.clone())
                        .or_insert_with(|| restored(id, data.clone()));
                }
            }
        }
        log::info(
            "agents_loaded_from_state",
            json!({
                "count": fleet.agents.len(),
                "desired_agents": fleet.desired_agents,
                "swarm_paused": fleet.swarm_paused,
                "state_file": self.config.state_file,
            }),
        );
    }

    /// Runs the supervision, sampling and saving loops until `stop`.
    pub fn start_background(self: &Arc<Self>, stop: &watch::Receiver<bool>) -> JoinSet<()> {
        let mut loops = JoinSet::new();
        let (manager, stopped) = (Arc::clone(self), stop.clone());
        loops.spawn(async move { manager.monitor_processes(stopped).await });
        let (manager, stopped) = (Arc::clone(self), stop.clone());
        loops.spawn(async move {
            let status = || manager.swarm_status();
            manager.timeseries.run(status, stopped).await;
        });
        let (manager, stopped) = (Arc::clone(self), stop.clone());
        loops.spawn(async move { manager.save_periodically(stopped).await });
        loops
    }

    async fn save_periodically(&self, mut stop: watch::Receiver<bool>) {
        let interval = match self.config.save_interval_s {
            s if s > 0.0 => s,
            _ => SAVE_INTERVAL_S,
        };
        let interval = Duration::try_from_secs_f64(interval)
            .unwrap_or(Duration::MAX)
            .max(Duration::from_millis(10));
        loop {
            tokio::select! {
                biased;
                () = cancelled(&mut stop) => return,
                () = tokio::time::sleep(interval) => self.save_state(),
            }
        }
    }

    /// Stops starting agents, stops every process, and saves the state. How
    /// many agents are wanted is kept.
    pub async fn shutdown(self: &Arc<Self>) {
        lock(&self.fleet).closing = true;
        self.cancel_restarts(None).await;
        self.cancel_spawn().await;
        let ids: Vec<String> = lock(&self.fleet).processes.keys().cloned().collect();
        self.kill_agents(&ids).await;
        self.save_state();
    }
}

/// Writes `state` to `path`, readable by the owner only: it holds config
/// paths and whatever workers reported.
fn write_private(path: &std::path::Path, state: &Value) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(&serde_json::to_vec_pretty(state)?)
}

fn read_state(path: &std::path::Path) -> io::Result<Object> {
    crate::fileio::make_private(path)?;
    if fs::metadata(path)?.len() > MAX_STATE_BYTES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn restored(id: &str, data: Object) -> AgentStatus {
    let has_state = data
        .get("state")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let mut agent = AgentStatus::from_map(data);
    id.clone_into(&mut agent.agent_id);
    let was_at_work = matches!(
        agent.state.as_str(),
        "running" | "recovering" | "disconnected" | "queued"
    );
    if was_at_work || !has_state {
        "stopped".clone_into(&mut agent.state);
    }
    agent
}
