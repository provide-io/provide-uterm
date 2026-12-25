// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starting agents in bulk, and in the background.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;
use tokio::time::Instant;

use super::commands;
use super::core::{cancelled, AgentManager};
use super::models::{AgentStatus, SpawnBatchRequest};
use super::process::agent_id_at;
use super::{lock, log};

/// How long a restarting agent has to exit before the restart is given up.
const RESTART_EXIT_TIMEOUT: Duration = Duration::from_secs(60);
const RESTART_POLL: Duration = Duration::from_millis(500);

/// What a batch spawn achieved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmOutcome {
    /// The agents started.
    pub started: Vec<String>,
    /// Whether the batch was cancelled before its last group.
    pub cancelled: bool,
}

impl AgentManager {
    /// Cancels the batch in progress and waits for background launches to
    /// settle. Returns whether there was a batch to cancel.
    pub async fn cancel_spawn(&self) -> bool {
        let Some(cancel) = lock(&self.supervisor.spawn_cancel).take() else {
            return false;
        };
        // Nobody listens once the batch has finished.
        let _ = cancel.send(true);
        self.wait_for_launches().await;
        true
    }

    /// Waits for every background launch started so far.
    pub(super) async fn wait_for_launches(&self) {
        let mut launches = std::mem::take(&mut *lock(&self.supervisor.launches));
        while launches.join_next().await.is_some() {}
    }

    /// Starts a batch in the background, cancelling the one before it.
    pub async fn start_spawn_swarm(self: &Arc<Self>, batch: SpawnBatchRequest) {
        self.cancel_spawn().await;
        let (cancel, stop) = watch::channel(false);
        *lock(&self.supervisor.spawn_cancel) = Some(cancel);
        let manager = Arc::clone(self);
        lock(&self.supervisor.launches).spawn(async move {
            manager.spawn_swarm(&batch, stop).await;
        });
    }

    /// Registers every agent of a batch as queued, then starts them group by
    /// group until done or `stop`. An agent that fails to start does not hold
    /// up the rest; agents past the fleet limit are not registered.
    pub async fn spawn_swarm(
        &self,
        batch: &SpawnBatchRequest,
        mut stop: watch::Receiver<bool>,
    ) -> SwarmOutcome {
        {
            let mut naming = lock(&self.supervisor.naming);
            naming.style.clone_from(&batch.name_style);
            naming.base.clone_from(&batch.name_base);
        }
        let total = batch.config_paths.len();
        let first = self.allocate_agent_indexes(total);
        let agents: Vec<(String, &String)> = (first..)
            .map(agent_id_at)
            .zip(&batch.config_paths)
            .collect();
        {
            let mut fleet = lock(&self.fleet);
            for (id, config) in &agents {
                if fleet.agents.len() >= self.config.max_agents {
                    break;
                }
                fleet
                    .agents
                    .entry(id.clone())
                    .or_insert_with(|| AgentStatus::queued(id, config));
            }
        }
        self.broadcast_status();

        let delay = Duration::try_from_secs_f64(batch.group_delay).unwrap_or_default();
        let mut started = Vec::new();
        for (index, group) in agents.chunks(batch.group_size.max(1)).enumerate() {
            if index > 0 {
                tokio::select! {
                    biased;
                    () = cancelled(&mut stop) => return SwarmOutcome { started, cancelled: true },
                    () = tokio::time::sleep(delay) => {}
                }
            }
            for (id, config) in group {
                match self.spawn_agent(config, id).await {
                    Ok(()) => started.push(id.clone()),
                    Err(error) => log::error(
                        "agent_spawn_failed_in_group",
                        json!({"agent_id": id, "config": config, "error": error.to_string()}),
                    ),
                }
            }
        }
        log::info(
            "swarm_spawn_complete",
            json!({"started": started.len(), "total": total}),
        );
        SwarmOutcome {
            started,
            cancelled: false,
        }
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
        let Err(error) = self.spawn_agent(config, agent_id).await else {
            return;
        };
        log::error(
            "stale_queued_agent_launch_failed",
            json!({"agent_id": agent_id, "error": error.to_string()}),
        );
        if let Some(agent) = lock(&self.fleet).agents.get_mut(agent_id) {
            // Someone else may have started it in the meantime.
            if agent.state == "queued" {
                "error".clone_into(&mut agent.state);
                agent.error_message = Some(format!("Launch failed: {error}"));
                agent.exit_reason = Some("launch_failed".to_owned());
            }
        }
        self.broadcast_status();
    }

    /// Starts `agent_id` again from `config` once it has exited, in the
    /// background. A restart already under way is left to finish.
    pub(super) fn restart_in_background(self: &Arc<Self>, agent_id: &str, config: String) {
        if !lock(&self.supervisor.restarting).insert(agent_id.to_owned()) {
            return;
        }
        let (manager, id) = (Arc::clone(self), agent_id.to_owned());
        let mut restarts = lock(&self.supervisor.restarts);
        while restarts.try_join_next().is_some() {}
        restarts.spawn(async move {
            manager
                .respawn_after_exit(&id, &config, RESTART_EXIT_TIMEOUT, RESTART_POLL)
                .await;
            lock(&manager.supervisor.restarting).remove(&id);
        });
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
