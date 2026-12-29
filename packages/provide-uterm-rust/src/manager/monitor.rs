// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The supervision loop: what has exited, what has gone quiet, and what the
//! fleet is short of or has too many of.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::watch;

use super::core::{cancelled, AgentManager};
use super::handle::ProcessHandle;
use super::models::{truncate, AgentStatus};
use super::process::STOP_TIMEOUT;
use super::timeseries::modified_unix;
use super::{lock, log};

/// Worker logs older than this many seconds are deleted.
const WORKER_LOG_RETENTION_S: f64 = 3.0 * 86_400.0;
/// Passes between log clean-ups: about an hour at the default interval.
const PASSES_PER_CLEANUP: u32 = 360;
/// Shortest pause between passes, whatever is configured.
const MIN_INTERVAL: Duration = Duration::from_millis(100);

/// Delay before replacing an agent that failed again.
const BACKOFF_BASE: Duration = Duration::from_secs(10);
/// Longest that delay grows.
const BACKOFF_MAX: Duration = Duration::from_secs(300);

/// Slows the replacement of agents that keep failing. The first failure is
/// replaced at once; each further one doubles the wait, up to five minutes. A
/// pass that finds the fleet complete and healthy starts over.
#[derive(Debug, Default)]
pub(super) struct RespawnBackoff {
    failures: u32,
    not_before: Option<Instant>,
}

impl RespawnBackoff {
    pub(super) fn failed(&mut self, now: Instant) {
        if self.failures > 0 {
            let doublings = (self.failures - 1).min(16);
            let delay = BACKOFF_BASE.saturating_mul(1 << doublings).min(BACKOFF_MAX);
            self.not_before = Some(now + delay);
        }
        self.failures = self.failures.saturating_add(1);
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn is_waiting(&self, now: Instant) -> bool {
        self.not_before.is_some_and(|t| now < t)
    }
}

/// Records on an agent how its process ended.
pub(super) fn set_exit_state(agent: &mut AgentStatus, code: i32, now: f64) {
    let is_unset = |text: &Option<String>| text.as_deref().unwrap_or_default().is_empty();
    let (state, reason) = if code != 0 {
        if is_unset(&agent.error_message) {
            agent.error_message = Some(format!("Process exited with code {code}"));
        }
        agent.stopped_at = Some(now);
        ("error", format!("exit_code_{code}"))
    } else if agent.state == "error" || !is_unset(&agent.error_message) {
        ("error", "reported_error_then_exit_0".to_owned())
    } else {
        agent.completed_at = Some(now);
        agent.stopped_at = Some(now);
        ("completed", "target_reached".to_owned())
    };
    state.clone_into(&mut agent.state);
    if is_unset(&agent.exit_reason) {
        agent.exit_reason = Some(reason);
    }
}

fn first_config(agents: &[AgentStatus]) -> Option<String> {
    agents
        .iter()
        .filter_map(|a| a.config.clone())
        .find(|c| !c.is_empty())
}

/// The config to start another agent from: one in use, else one that was, else
/// the last that started anything.
pub(super) fn pick_config(
    active: &[AgentStatus],
    dead: &[AgentStatus],
    last: Option<String>,
) -> Option<String> {
    first_config(active).or_else(|| first_config(dead)).or(last)
}

impl AgentManager {
    /// Supervises the fleet until `stop`.
    pub(super) async fn monitor_processes(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let interval = Duration::from_secs(self.config.health_check_interval_s).max(MIN_INTERVAL);
        let mut pass = 0_u32;
        loop {
            tokio::select! {
                biased;
                () = cancelled(&mut stop) => return,
                () = self.supervise() => {}
            }
            pass = (pass + 1) % PASSES_PER_CLEANUP;
            if pass == 0 {
                self.cleanup_old_worker_logs();
            }
            tokio::select! {
                biased;
                () = cancelled(&mut stop) => return,
                () = tokio::time::sleep(interval) => {}
            }
        }
    }

    /// One pass over the fleet.
    pub(super) async fn supervise(self: &Arc<Self>) {
        self.handle_exited_processes();
        while lock(&self.supervisor.launches).try_join_next().is_some() {}
        self.handle_heartbeat_timeouts().await;
        self.handle_stale_queued();
        self.handle_bust_respawn().await;
        self.handle_desired_state().await;
    }

    pub(super) fn handle_exited_processes(&self) {
        let now = self.now();
        let exited: Vec<(String, i32)> = {
            let mut fleet = lock(&self.fleet);
            let exited: Vec<(String, i32)> = fleet
                .processes
                .iter()
                .filter_map(|(id, process)| Some((id.clone(), process.poll()?)))
                .collect();
            for (id, code) in &exited {
                fleet.processes.remove(id);
                if let Some(agent) = fleet.agents.get_mut(id) {
                    set_exit_state(agent, *code, now);
                }
            }
            exited
        };
        for (id, code) in &exited {
            log::warn(
                "terminal.agent.exited",
                json!({"agent_id": id, "exit_code": code}),
            );
        }
        if !exited.is_empty() {
            self.broadcast_status();
        }
    }

    /// Stops processes already taken out of the registry, all at once. If the
    /// caller is cancelled the handles are dropped, which kills the rest.
    async fn stop_processes(self: &Arc<Self>, processes: Vec<(String, Arc<dyn ProcessHandle>)>) {
        let mut stops = tokio::task::JoinSet::new();
        for (id, process) in processes {
            let manager = Arc::clone(self);
            stops.spawn(async move {
                manager
                    .stop_process(&id, process.as_ref(), STOP_TIMEOUT)
                    .await;
            });
        }
        while stops.join_next().await.is_some() {}
    }

    pub(super) async fn handle_heartbeat_timeouts(self: &Arc<Self>) {
        let now = self.now();
        let timeout = self.config.heartbeat_timeout_s;
        let mut stops = Vec::new();
        let mut quiet = Vec::new();
        {
            let mut fleet = lock(&self.fleet);
            for (id, agent) in &mut fleet.agents {
                if !agent.is_running() || now - agent.last_update_time <= timeout {
                    continue;
                }
                "error".clone_into(&mut agent.state);
                agent.error_message = Some(format!(
                    "No heartbeat in {timeout:.0}s - agent process may have crashed or is stuck"
                ));
                agent.error_type = Some("HeartbeatTimeout".to_owned());
                agent.error_timestamp = Some(now);
                agent.exit_reason = Some("heartbeat_timeout".to_owned());
                agent.stopped_at = Some(now);
                quiet.push(id.clone());
            }
            for id in &quiet {
                if let Some(process) = fleet.processes.remove(id) {
                    stops.push((id.clone(), process));
                }
            }
        }
        for id in &quiet {
            log::warn(
                "agent_heartbeat_timeout",
                json!({"agent_id": id, "timeout_s": timeout}),
            );
        }
        self.stop_processes(stops).await;
        if !quiet.is_empty() {
            self.broadcast_status();
        }
    }

    /// Launches agents left queued too long, unless the desired-state pass is
    /// in charge of the fleet's size.
    pub(super) fn handle_stale_queued(self: &Arc<Self>) {
        let now = self.now();
        let mut launches = Vec::new();
        {
            let mut fleet = lock(&self.fleet);
            let mut queued_since = lock(&self.supervisor.queued_since);
            let is_waiting = |a: &AgentStatus| a.is_queued() && a.started_at.is_none();
            queued_since.retain(|id, _| fleet.agents.get(id).is_some_and(is_waiting));
            let desired = fleet.desired_agents;
            for (id, agent) in &mut fleet.agents {
                if !is_waiting(agent) {
                    continue;
                }
                let Some(&since) = queued_since.get(id) else {
                    queued_since.insert(id.clone(), now);
                    continue;
                };
                if now - since < self.options.queued_launch_delay_s {
                    continue;
                }
                queued_since.remove(id);
                if desired > 0 {
                    continue;
                }
                if let Some(config) = agent.config.clone().filter(|c| !c.is_empty()) {
                    launches.push((id.clone(), config, now - since));
                } else {
                    "stopped".clone_into(&mut agent.state);
                    agent.exit_reason = Some("no_config".to_owned());
                }
            }
        }
        for (id, config, queued_s) in launches {
            log::warn(
                "stale_queued_agent_launching",
                json!({"agent_id": id, "queued_s": truncate(queued_s)}),
            );
            self.launch_in_background(id, config);
        }
    }

    /// Stops agents reporting themselves bust, when that is switched on.
    pub(super) async fn handle_bust_respawn(self: &Arc<Self>) {
        let now = self.now();
        let mut stops = Vec::new();
        let mut killed = Vec::new();
        {
            let mut fleet = lock(&self.fleet);
            if !fleet.bust_respawn || fleet.swarm_paused {
                return;
            }
            let bust: Vec<String> = fleet
                .agents
                .values()
                .filter(|a| a.state == "running" && is_bust(a))
                .map(|a| a.agent_id.clone())
                .collect();
            for id in bust {
                let process = fleet.processes.remove(&id);
                let Some(agent) = fleet.agents.get_mut(&id) else {
                    continue;
                };
                "stopped".clone_into(&mut agent.state);
                agent.exit_reason = Some("bust_respawn".to_owned());
                agent.stopped_at = Some(now);
                stops.extend(process.map(|p| (id.clone(), p)));
                killed.push(id);
            }
        }
        if killed.is_empty() {
            return;
        }
        for id in &killed {
            log::info("bust_respawn_killing_agent", json!({"agent_id": id}));
        }
        self.stop_processes(stops).await;
        self.broadcast_status();
    }

    /// Deletes rotated logs, and logs of agents no longer registered, once
    /// they are old. Returns how many went.
    pub(super) fn cleanup_old_worker_logs(&self) -> usize {
        let cutoff = self.now() - WORKER_LOG_RETENTION_S;
        let Ok(entries) = fs::read_dir(self.log_dir()) else {
            return 0;
        };
        let is_registered = |id: &str| lock(&self.fleet).agents.contains_key(id);
        let mut deleted = 0;
        for entry in entries.flatten() {
            let expired = entry.metadata().is_ok_and(|m| {
                !m.is_dir() && modified_unix(&m).is_some_and(|mtime| mtime < cutoff)
            });
            if !expired {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let orphaned = name
                .strip_suffix(".log")
                .is_some_and(|id| !is_registered(id));
            if (orphaned || name.ends_with(".prev")) && fs::remove_file(entry.path()).is_ok() {
                deleted += 1;
            }
        }
        if deleted > 0 {
            log::info("worker_log_cleanup", json!({"deleted": deleted}));
        }
        deleted
    }

    /// Brings the fleet to its desired size, replacing agents that finished.
    pub(super) async fn handle_desired_state(self: &Arc<Self>) {
        let (desired, dead, stops, active) = {
            let mut fleet = lock(&self.fleet);
            let desired = fleet.desired_agents;
            if desired == 0 || fleet.swarm_paused || fleet.closing {
                return;
            }
            let ids: Vec<String> = fleet
                .agents
                .iter()
                .filter(|(_, a)| fleet.has_finished(a))
                .map(|(id, _)| id.clone())
                .collect();
            let mut dead = Vec::new();
            let mut stops = Vec::new();
            for id in ids {
                dead.extend(fleet.agents.remove(&id));
                if let Some(process) = fleet.processes.remove(&id) {
                    stops.push((id, process));
                }
            }
            let active: Vec<AgentStatus> = fleet
                .agents
                .values()
                .filter(|a| a.is_active() || fleet.is_coming(&a.agent_id))
                .cloned()
                .collect();
            (desired, dead, stops, active)
        };

        let now = Instant::now();
        let waiting = {
            let mut backoff = lock(&self.supervisor.backoff);
            if dead.iter().any(|a| a.state == "error") {
                backoff.failed(now);
            } else if active.len() >= desired {
                backoff.reset();
            }
            backoff.is_waiting(now)
        };
        if active.len() < desired {
            let last = lock(&self.supervisor.last_spawn_config).clone();
            let config = pick_config(&active, &dead, last);
            match config {
                // The dead agents are gone, so what they ran is kept here.
                Some(config) if waiting => {
                    lock(&self.supervisor.last_spawn_config).get_or_insert(config);
                }
                Some(config) => self.spawn_to_desired(desired - active.len(), &config),
                None => {}
            }
        } else if active.len() > desired {
            self.kill_excess(active.len() - desired, &active).await;
        }
        self.stop_processes(stops).await;
    }

    /// Queues and launches up to `deficit` agents from `config`, as far as
    /// the fleet limit allows.
    pub(super) fn spawn_to_desired(self: &Arc<Self>, deficit: usize, config: &str) {
        for _ in 0..deficit {
            let id = self.allocate_agent_id();
            {
                let mut fleet = lock(&self.fleet);
                if fleet.desired_agents == 0 {
                    return; // the fleet was ended meanwhile
                }
                if fleet.agents.len() >= self.config.max_agents {
                    log::warn(
                        "desired_state_at_max_agents",
                        json!({"desired": fleet.desired_agents, "max_agents": self.config.max_agents}),
                    );
                    return;
                }
                fleet
                    .agents
                    .insert(id.clone(), AgentStatus::queued(&id, config));
            }
            log::info(
                "desired_state_spawning",
                json!({"agent_id": id, "deficit": deficit}),
            );
            self.launch_in_background(id, config.to_owned());
        }
    }

    /// Stops and forgets the `excess` agents with the highest ids.
    pub(super) async fn kill_excess(self: &Arc<Self>, excess: usize, active: &[AgentStatus]) {
        let mut ids: Vec<String> = active.iter().map(|a| a.agent_id.clone()).collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids.truncate(excess);
        for id in &ids {
            log::info(
                "desired_state_killing",
                json!({"agent_id": id, "excess": excess}),
            );
        }
        self.kill_agents(&ids).await;
        let mut fleet = lock(&self.fleet);
        for id in &ids {
            fleet.agents.remove(id);
            fleet.processes.remove(id);
        }
    }
}

fn is_bust(agent: &AgentStatus) -> bool {
    agent
        .extra
        .get("activity_context")
        .and_then(Value::as_str)
        .is_some_and(|context| context.eq_ignore_ascii_case("bust"))
}
