// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starting agents in bulk, and in the background.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::commands;
use super::core::AgentManager;
use super::models::{AgentStatus, SpawnBatchRequest};
use super::process::{agent_id_at, SpawnError};
use super::{lock, log};

/// How long a restarting agent has to exit before the restart is given up.
const RESTART_EXIT_TIMEOUT: Duration = Duration::from_secs(60);
const RESTART_POLL: Duration = Duration::from_millis(500);

/// One agent of a batch.
struct Launch {
    agent_id: String,
    config: String,
    /// Whether it is registered and waits for its turn.
    is_queued: bool,
}

impl AgentManager {
    /// Ends the batch in progress and every launch in the background, and has
    /// those that waited for one be stopped: nobody starts them any more, and
    /// left as they are they would be started later all the same. Returns
    /// whether there was anything to end.
    pub async fn cancel_spawn(&self) -> bool {
        let mut launches = std::mem::take(&mut *lock(&self.supervisor.launches));
        while launches.try_join_next().is_some() {}
        let had_some = !launches.is_empty();
        // A process is started and entered in one go, so none is lost here.
        launches.shutdown().await;
        let now = self.now();
        let waiting = self
            .once_settled(None, |fleet| {
                let queued = fleet.agents.values_mut().filter(|a| a.is_queued());
                queued
                    .map(|agent| {
                        "stopped".clone_into(&mut agent.state);
                        agent.exit_reason = Some("launch_cancelled".to_owned());
                        agent.stopped_at = Some(now);
                    })
                    .count()
            })
            .await;
        if waiting > 0 {
            self.broadcast_status();
        }
        had_some
    }

    /// Starts a batch in the background, cancelling the one before it.
    pub async fn start_spawn_swarm(self: &Arc<Self>, batch: SpawnBatchRequest) {
        self.cancel_spawn().await;
        // Queued before this returns: whoever asked may look for them at once.
        let agents = self.queue_batch(&batch);
        let manager = Arc::clone(self);
        lock(&self.supervisor.launches).spawn(async move {
            manager.start_batch(&agents, &batch).await;
        });
    }

    /// Starts a batch and waits for its end. Returns the ids of those started.
    pub async fn spawn_swarm(&self, batch: &SpawnBatchRequest) -> Vec<String> {
        let agents = self.queue_batch(batch);
        self.start_batch(&agents, batch).await
    }

    /// Gives every agent of a batch its id, and registers those there is room
    /// for as queued.
    fn queue_batch(&self, batch: &SpawnBatchRequest) -> Vec<Launch> {
        {
            let mut naming = lock(&self.supervisor.naming);
            naming.style.clone_from(&batch.name_style);
            naming.base.clone_from(&batch.name_base);
        }
        let total = batch.config_paths.len();
        let first = self.allocate_agent_indexes(total);
        let mut agents: Vec<Launch> = (first..)
            .zip(&batch.config_paths)
            .map(|(index, config)| Launch {
                agent_id: agent_id_at(index),
                config: config.clone(),
                is_queued: false,
            })
            .collect();
        {
            let mut fleet = lock(&self.fleet);
            for launch in &mut agents {
                if fleet.agents.len() >= self.config.max_agents {
                    break;
                }
                let id = launch.agent_id.clone();
                let agent = AgentStatus::queued(&id, &launch.config);
                fleet.agents.entry(id).or_insert(agent);
                launch.is_queued = true;
            }
        }
        self.broadcast_status();
        agents
    }

    /// Starts the agents of a batch group by group. There may be room for one
    /// that is not queued by the time it is its turn. One that fails to start,
    /// or that somebody has started or removed meanwhile, does not hold up the
    /// rest.
    async fn start_batch(&self, agents: &[Launch], batch: &SpawnBatchRequest) -> Vec<String> {
        let delay = Duration::try_from_secs_f64(batch.group_delay).unwrap_or_default();
        let mut started = Vec::new();
        for (index, group) in agents.chunks(batch.group_size.max(1)).enumerate() {
            if index > 0 {
                tokio::time::sleep(delay).await;
            }
            for launch in group {
                let (id, config) = (&launch.agent_id, &launch.config);
                match self.start_agent(config, id, launch.is_queued).await {
                    Ok(()) => started.push(id.clone()),
                    Err(error) => {
                        self.launch_failed("agent_spawn_failed_in_group", id, config, &error);
                    }
                }
            }
        }
        log::info(
            "swarm_spawn_complete",
            json!({"started": started.len(), "total": agents.len()}),
        );
        started
    }

    /// Starts a queued agent in the background.
    pub(super) fn launch_in_background(self: &Arc<Self>, agent_id: String, config: String) {
        let manager = Arc::clone(self);
        lock(&self.supervisor.launches).spawn(async move {
            manager.launch_queued_agent(&agent_id, &config).await;
        });
    }

    /// Starts a queued agent, recording on it why it could not be started.
    pub(super) async fn launch_queued_agent(&self, agent_id: &str, config: &str) {
        if let Err(error) = self.start_agent(config, agent_id, true).await {
            self.launch_failed("stale_queued_agent_launch_failed", agent_id, config, &error);
        }
    }

    /// Notes on an agent why it was not started, unless somebody else has
    /// started or removed it meanwhile.
    fn launch_failed(&self, event: &str, agent_id: &str, config: &str, error: &SpawnError) {
        if matches!(error, SpawnError::NotQueued(_)) {
            return;
        }
        log::error(
            event,
            json!({"agent_id": agent_id, "config": config, "error": error.to_string()}),
        );
        let now = self.now();
        if let Some(agent) = lock(&self.fleet).agents.get_mut(agent_id) {
            if agent.is_queued() {
                "error".clone_into(&mut agent.state);
                agent.error_message = Some(format!("Launch failed: {error}"));
                agent.exit_reason = Some("launch_failed".to_owned());
                agent.stopped_at = Some(now);
            }
        }
        self.broadcast_status();
    }

    /// Starts `agent_id` again from `config` once it has exited, in the
    /// background. A restart already under way is left to finish.
    pub(super) fn restart_in_background(self: &Arc<Self>, agent_id: &str, config: String) {
        let mut fleet = lock(&self.fleet);
        if fleet.restarting.contains_key(agent_id) {
            return;
        }
        let (manager, id) = (Arc::clone(self), agent_id.to_owned());
        let restart = tokio::spawn(async move {
            manager
                .respawn_after_exit(&id, &config, RESTART_EXIT_TIMEOUT, RESTART_POLL)
                .await;
            let mut fleet = lock(&manager.fleet);
            // Another may have taken its place once this one was cancelled.
            let is_own = |restart: &JoinHandle<()>| restart.id() == tokio::task::id();
            if fleet.restarting.get(&id).is_some_and(is_own) {
                fleet.restarting.remove(&id);
            }
        });
        fleet.restarting.insert(agent_id.to_owned(), restart);
    }

    /// Has the agent given, or every agent, stay ended that was to be started
    /// again, and waits until nothing starts it any more.
    pub(super) async fn cancel_restarts(&self, agent_id: Option<&str>) {
        let restarts: Vec<JoinHandle<()>> = {
            let mut fleet = lock(&self.fleet);
            match agent_id {
                Some(id) => fleet.restarting.remove(id).into_iter().collect(),
                None => fleet
                    .restarting
                    .drain()
                    .map(|(_, restart)| restart)
                    .collect(),
            }
        };
        for restart in &restarts {
            restart.abort();
        }
        for restart in restarts {
            // Cancelled, or done already.
            let _ = restart.await;
        }
    }

    /// Waits for an agent told to restart to exit, then starts it again.
    pub(super) async fn respawn_after_exit(
        &self,
        agent_id: &str,
        config: &str,
        timeout: Duration,
        poll: Duration,
    ) {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                log::warn(
                    "respawn_after_restart_exit_timeout",
                    json!({"agent_id": agent_id, "timeout_s": timeout.as_secs_f64()}),
                );
                return;
            }
            tokio::time::sleep(poll).await;
            match lock(&self.fleet).agents.get(agent_id) {
                None => return,
                Some(agent) if agent.is_terminal() => break,
                Some(_) => {}
            }
        }
        // A worker can report itself finished before its process is gone.
        let lingering = lock(&self.fleet).processes.remove(agent_id);
        if let Some(process) = lingering {
            self.stop_process(agent_id, process.as_ref(), super::process::STOP_TIMEOUT)
                .await;
        }
        if let Some(agent) = lock(&self.fleet).agents.get_mut(agent_id) {
            commands::discard(agent);
        }
        match self.spawn_agent(config, agent_id).await {
            Ok(()) => log::info(
                "respawn_after_restart_complete",
                json!({"agent_id": agent_id}),
            ),
            Err(error) => log::warn(
                "respawn_after_restart_failed",
                json!({"agent_id": agent_id, "config_path": config, "error": error.to_string()}),
            ),
        }
    }
}
