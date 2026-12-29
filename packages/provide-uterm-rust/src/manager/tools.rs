// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The manager's MCP tools, as plain calls on an in-process manager. Wiring
//! them into an MCP server is left to the MCP layer.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::Value;

use super::models::{object, AgentStatus, Object, SpawnBatchRequest};
use super::{commands, lock, AgentManager};

/// How many tools [`ManagerTools`] offers.
pub const TOOL_COUNT: usize = 15;

/// The tools, bound to a manager.
#[derive(Clone)]
pub struct ManagerTools {
    manager: Arc<AgentManager>,
    /// Agent fields left out of [`Self::swarm_status`] unless telemetry is
    /// asked for.
    pub telemetry_fields: BTreeSet<String>,
}

fn unknown_agent(agent_id: &str) -> Object {
    object! {"error": format!("Agent {agent_id} not found")}
}

impl ManagerTools {
    /// Binds the tools to `manager`.
    #[must_use]
    pub fn new(manager: Arc<AgentManager>) -> Self {
        Self {
            manager,
            telemetry_fields: BTreeSet::new(),
        }
    }

    /// Runs `f` on an agent, or describes its absence.
    fn with_agent(&self, agent_id: &str, f: impl FnOnce(&mut AgentStatus) -> Object) -> Object {
        lock(&self.manager.fleet)
            .agents
            .get_mut(agent_id)
            .map_or_else(|| unknown_agent(agent_id), f)
    }

    /// The swarm status.
    #[must_use]
    pub fn swarm_status(&self, include_telemetry: bool) -> Object {
        let mut status = self.manager.swarm_status().to_map();
        if !include_telemetry {
            if let Some(Value::Array(agents)) = status.get_mut("agents") {
                for agent in agents.iter_mut().filter_map(Value::as_object_mut) {
                    agent.retain(|field, _| !self.telemetry_fields.contains(field));
                }
            }
        }
        status
    }

    /// Starts a batch. The operator's own process sees a refused path in full.
    pub async fn swarm_spawn_batch(&self, mut batch: SpawnBatchRequest) -> Object {
        let max = self.manager.config.max_agents;
        if batch.config_paths.len() > max {
            return object! {"error": format!("config_paths must not exceed max agents ({max})")};
        }
        for path in &mut batch.config_paths {
            *path = match self.manager.validate_config_path(path) {
                Ok(path) => path,
                Err(rejected) => return object! {"error": rejected.to_string()},
            };
        }
        batch.group_size = batch.group_size.max(1);
        self.manager.begin_batch(batch).await
    }

    /// Pauses the swarm.
    #[must_use]
    pub fn swarm_pause(&self) -> Object {
        self.manager.pause_swarm()
    }

    /// Resumes the swarm.
    #[must_use]
    pub fn swarm_resume(&self) -> Object {
        self.manager.resume_swarm()
    }

    /// Stops every agent.
    pub async fn swarm_kill_all(&self) -> Object {
        self.manager.kill_all().await
    }

    /// Stops and forgets every agent.
    pub async fn swarm_clear(&self) -> Object {
        self.manager.clear_swarm().await
    }

    /// Forgets the agents that have finished.
    pub async fn swarm_prune(&self) -> Object {
        self.manager.prune_dead().await
    }

    /// Sets the fleet size to maintain.
    #[must_use]
    pub fn swarm_set_desired(&self, count: usize) -> Object {
        let max = self.manager.config.max_agents;
        if count > max {
            return object! {"error": format!("count must be <= max agents ({max})")};
        }
        self.manager.set_desired(count);
        self.manager.broadcast_status();
        object! {"desired_agents": count}
    }

    /// Lists agents, only those in `state` unless it is empty.
    #[must_use]
    pub fn agent_list(&self, state: &str) -> Object {
        let rows: Vec<Object> = lock(&self.manager.fleet)
            .agents
            .values()
            .filter(|a| state.is_empty() || a.state == state)
            .map(AgentStatus::to_map)
            .collect();
        object! {"total": rows.len(), "agents": rows}
    }

    /// One agent's status.
    #[must_use]
    pub fn agent_status(&self, agent_id: &str) -> Object {
        self.with_agent(agent_id, |agent| agent.to_map())
    }

    /// Stops an agent.
    pub async fn agent_kill(&self, agent_id: &str) -> Object {
        let has_process = {
            let mut fleet = lock(&self.manager.fleet);
            let has_process = fleet.processes.contains_key(agent_id) || fleet.is_coming(agent_id);
            match fleet.agents.get_mut(agent_id) {
                None => return unknown_agent(agent_id),
                Some(agent) if !has_process => "stopped".clone_into(&mut agent.state),
                Some(_) => {}
            }
            has_process
        };
        if has_process {
            self.manager.kill_agent(agent_id).await;
        }
        {
            let mut fleet = lock(&self.manager.fleet);
            fleet.desired_agents = fleet.desired_agents.saturating_sub(1);
        }
        self.manager.broadcast_status();
        object! {"agent_id": agent_id, "action": "kill", "state": "stopped"}
    }

    fn set_paused(&self, agent_id: &str, action: &str, paused: bool) -> Object {
        let result = self.with_agent(agent_id, |agent| {
            agent.paused = paused;
            object! {"agent_id": agent_id, "action": action, "paused": paused}
        });
        self.manager.broadcast_status();
        result
    }

    /// Pauses an agent.
    #[must_use]
    pub fn agent_pause(&self, agent_id: &str) -> Object {
        self.set_paused(agent_id, "pause", true)
    }

    /// Resumes an agent.
    #[must_use]
    pub fn agent_resume(&self, agent_id: &str) -> Object {
        self.set_paused(agent_id, "resume", false)
    }

    /// Queues a restart command for an agent.
    #[must_use]
    pub fn agent_restart(&self, agent_id: &str) -> Object {
        let now = self.manager.now();
        let result = self.with_agent(agent_id, |agent| {
            let command = commands::queue(agent, "restart", &Object::new(), now);
            object! {"agent_id": agent_id, "action": "restart", "queued": true, "command": command}
        });
        self.manager.broadcast_status();
        result
    }

    /// An agent's recent actions, and its last error.
    #[must_use]
    pub fn agent_events(&self, agent_id: &str) -> Object {
        self.with_agent(agent_id, |agent| {
            let mut events: Vec<Object> = agent
                .recent_actions
                .iter()
                .map(|action| {
                    let mut event = object! {"type": "action"};
                    event.extend(action.clone());
                    event
                })
                .collect();
            if let Some(message) = agent.error_message.as_deref().filter(|m| !m.is_empty()) {
                events.push(object! {
                    "type": "error",
                    "message": message,
                    "error_type": agent.error_type,
                    "timestamp": agent.error_timestamp,
                });
            }
            object! {"agent_id": agent_id, "state": agent.state, "events": events}
        })
    }
}
