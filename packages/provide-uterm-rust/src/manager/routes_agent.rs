// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Per-agent routes: listing, control, and the worker's self-reports.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use serde_json::{json, Value};

use super::commands;
use super::http::{error_response, ok, query_param, with_status, JsonBody};
use super::models::{as_float, as_int, object, rows, string, AgentStatus, Object};
use super::process::STOP_TIMEOUT;
use super::sandbox::is_valid_agent_id;
use super::validate::{is_falsy, validate, REGISTER_FIELDS, STATUS_FIELDS};
use super::{lock, AgentManager};

/// The most that the fields a worker made up may take of its record, as JSON.
const MAX_EXTRA_BYTES: usize = 1024 * 1024;
/// Fields only an operator may set; a worker naming one is refused.
const OPERATOR_FIELDS: [&str; 9] = [
    "config",
    "hijacked_at",
    "hijacked_by",
    "is_hijacked",
    "manager_command_history",
    "paused",
    "pending_command_payload",
    "pending_command_seq",
    "pending_command_type",
];
/// Most events one request returns.
const MAX_EVENTS: usize = 50;

type Manager = State<Arc<AgentManager>>;
type AgentId = Path<String>;

pub(super) fn routes() -> Router<Arc<AgentManager>> {
    Router::new()
        .route("/agents", get(list))
        .route("/agent/{agent_id}", delete(remove))
        .route("/agent/{agent_id}/status", get(details).post(update_status))
        .route("/agent/{agent_id}/details", get(details))
        .route("/agent/{agent_id}/session-data", get(session_data))
        .route("/agent/{agent_id}/events", get(events))
        .route("/agent/{agent_id}/register", post(register))
        .route("/agent/{agent_id}/set-goal", post(set_goal))
        .route("/agent/{agent_id}/set-directive", post(set_directive))
        .route("/agent/{agent_id}/cancel-command", post(cancel_command))
        .route("/agent/{agent_id}/pause", post(pause))
        .route("/agent/{agent_id}/resume", post(resume))
        .route("/agent/{agent_id}/restart", post(restart))
}

fn unknown_agent(agent_id: &str) -> Response {
    let message = format!("Agent {agent_id} not found");
    error_response(StatusCode::NOT_FOUND, &message)
}

/// What an operator's action on an agent came to.
struct Action<'a> {
    agent_id: &'a str,
    name: &'a str,
    state: &'a str,
    result: Object,
}

impl Action<'_> {
    fn respond(self, source: &str, applied: bool, queued: bool) -> Response {
        ok(object! {
            "agent_id": self.agent_id,
            "action": self.name,
            "source": source,
            "applied": applied,
            "queued": queued,
            "result": self.result,
            "state": self.state,
        })
    }

    /// The worker will act on it at its next report.
    fn queued(self) -> Response {
        self.respond("worker_queue", false, true)
    }

    /// The manager has acted on it.
    fn applied(self) -> Response {
        self.respond("manager", true, false)
    }
}

async fn list(State(manager): Manager, RawQuery(query): RawQuery) -> Response {
    let query = query.unwrap_or_default();
    let state = query_param(&query, "state");
    let interactive_only = query_param(&query, "interactive_only").as_deref() == Some("true");
    let mut agents: Vec<(AgentStatus, bool)> = lock(&manager.fleet)
        .agents
        .values()
        .filter(|a| state.as_ref().is_none_or(|s| *s == a.state))
        .map(|a| (a.clone(), is_interactive(a)))
        .filter(|&(_, interactive)| interactive || !interactive_only)
        .collect();
    agents.sort_by(|(a, _), (b, _)| {
        b.last_update_time
            .total_cmp(&a.last_update_time)
            .then_with(|| b.agent_id.cmp(&a.agent_id))
    });
    let rows: Vec<Object> = agents
        .into_iter()
        .map(|(agent, interactive)| {
            let mut row = agent.to_map();
            row.insert("interactive".to_owned(), json!(interactive));
            row
        })
        .collect();
    ok(object! {"total": rows.len(), "agents": rows})
}

/// Whether an operator can drive the agent's session.
fn is_interactive(agent: &AgentStatus) -> bool {
    let is_mcp = |c: &str| c.starts_with("mcp://");
    agent.session_id.as_deref().is_some_and(|s| !s.is_empty())
        && agent.config.as_deref().is_some_and(is_mcp)
}

async fn details(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    let row = lock(&manager.fleet)
        .agents
        .get(&agent_id)
        .map(AgentStatus::to_map);
    row.map_or_else(|| unknown_agent(&agent_id), ok)
}

/// The bare manager has no identity store to read from.
async fn session_data() -> Response {
    error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "Identity store not configured",
    )
}

fn unprocessable(message: &str) -> Response {
    error_response(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn fleet_full(max_agents: usize) -> Response {
    let message = format!("Max agents ({max_agents}) reached");
    error_response(StatusCode::TOO_MANY_REQUESTS, &message)
}

/// The refusal of a report with fields of the wrong type.
fn invalid_status(problems: &[Object]) -> Response {
    let body = object! {"error": "invalid agent status", "detail": problems};
    with_status(StatusCode::UNPROCESSABLE_ENTITY, body)
}

async fn register(
    State(manager): Manager,
    Path(agent_id): AgentId,
    JsonBody(body): JsonBody,
) -> Response {
    if !is_valid_agent_id(&agent_id) {
        return unprocessable("invalid agent_id");
    }
    let Some(mut data) = body else {
        return unprocessable("invalid request body");
    };
    let rejected: Vec<String> = OPERATOR_FIELDS
        .into_iter()
        .filter(|&field| data.contains_key(field))
        .map(|field| format!("'{field}'"))
        .collect();
    if !rejected.is_empty() {
        return unprocessable(&format!(
            "register may not set operator-authority fields: [{}]",
            rejected.join(", ")
        ));
    }

    if data.get("session_id").is_some_and(is_falsy) {
        data.remove("session_id");
    }
    let checked = validate(&mut data, &REGISTER_FIELDS);

    let now = manager.now();
    let mut fleet = lock(&manager.fleet);
    let existing = fleet.agents.get(&agent_id);
    let max = manager.config.max_agents;
    if existing.is_none() && fleet.agents.len() >= max {
        return fleet_full(max);
    }
    if let Err(problems) = checked {
        return invalid_status(&problems);
    }
    let created = existing.is_none();
    let mut merged = existing.map(AgentStatus::to_map).unwrap_or_default();
    let session_id = [data.get("session_id"), merged.get("session_id")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty())
        .unwrap_or(&agent_id)
        .to_owned();
    merged.extend(data);
    let mut agent = AgentStatus::from_map(merged);
    agent.agent_id.clone_from(&agent_id);
    agent.session_id = Some(session_id);
    agent.last_update_time = now;
    // Extra fields accumulate across registrations, so the body limit alone
    // does not bound them.
    if Value::Object(agent.extra.clone()).to_string().len() > MAX_EXTRA_BYTES {
        return unprocessable("agent status is too large");
    }
    fleet.agents.insert(agent_id, agent);
    ok(object! {"ok": true, "created": created})
}

/// Applies the fields of a validated report onto an agent.
fn apply_report(agent: &mut AgentStatus, mut report: Object) {
    // `0` and out-of-range values are not process ids.
    let pid = as_int(report.get("pid"));
    if (1..=i64::from(i32::MAX)).contains(&pid) {
        agent.pid = Some(pid);
    }
    for (field, slot) in [
        ("started_at", &mut agent.started_at),
        ("stopped_at", &mut agent.stopped_at),
        ("last_action_time", &mut agent.last_action_time),
        ("error_timestamp", &mut agent.error_timestamp),
    ] {
        if let Some(value) = report.get(field) {
            *slot = value.as_f64();
        }
    }
    for (field, slot) in [
        ("last_action", &mut agent.last_action),
        ("error_message", &mut agent.error_message),
        ("error_type", &mut agent.error_type),
        ("exit_reason", &mut agent.exit_reason),
    ] {
        if let Some(value) = report.remove(field) {
            *slot = string(value);
        }
    }
    if let Some(Value::String(state)) = report.remove("state") {
        agent.state = state;
    }
    if let Some(actions) = report.remove("recent_actions") {
        agent.recent_actions = rows(actions);
    }
}

/// Whether a report is older than the last one accepted.
fn is_stale(agent: &mut AgentStatus, reported_at: f64) -> bool {
    if reported_at <= 0.0 {
        return false;
    }
    if agent
        .status_reported_at
        .is_some_and(|last| reported_at < last)
    {
        return true;
    }
    agent.status_reported_at = Some(reported_at);
    false
}

async fn update_status(
    State(manager): Manager,
    Path(agent_id): AgentId,
    JsonBody(body): JsonBody,
) -> Response {
    if !is_valid_agent_id(&agent_id) {
        return unprocessable("invalid agent_id");
    }
    let Some(mut report) = body else {
        return unprocessable("invalid request body");
    };
    if let Err(problems) = validate(&mut report, &STATUS_FIELDS) {
        return invalid_status(&problems);
    }
    let now = manager.now();
    let mut answer = object! {"ok": true};
    {
        let mut fleet = lock(&manager.fleet);
        let max = manager.config.max_agents;
        if !fleet.agents.contains_key(&agent_id) && fleet.agents.len() >= max {
            return fleet_full(max);
        }
        let swarm_paused = fleet.swarm_paused;
        let agent = fleet
            .agents
            .entry(agent_id)
            .or_insert_with_key(|id| AgentStatus {
                pid: Some(0),
                state: "running".to_owned(),
                started_at: Some(now),
                // Without this an agent whose first report is stale would be
                // timed out against the epoch.
                last_update_time: now,
                ..AgentStatus::new(id)
            });
        let ack_seq = as_int(report.get("last_manager_command_seq"));
        commands::acknowledge(agent, ack_seq, now);
        if is_stale(agent, as_float(report.get("reported_at"))) {
            answer.insert("ignored".to_owned(), json!("stale_report"));
            return ok(answer);
        }
        apply_report(agent, report);
        agent.last_update_time = now;
        answer.insert("paused".to_owned(), json!(agent.paused || swarm_paused));
        if let Some(command) = commands::pending(agent, ack_seq) {
            answer.insert("manager_command".to_owned(), command);
        }
    }
    manager.broadcast_status();
    ok(answer)
}

/// Queues a command for an agent, returning it with the agent's state.
fn queue_for(
    manager: &AgentManager,
    agent_id: &str,
    kind: &str,
    payload: &Object,
    prepare: impl FnOnce(&mut AgentStatus),
) -> Option<(Object, String)> {
    let now = manager.now();
    let mut fleet = lock(&manager.fleet);
    let agent = fleet.agents.get_mut(agent_id)?;
    prepare(agent);
    let queued = commands::queue(agent, kind, payload, now);
    Some((queued, agent.state.clone()))
}

async fn set_goal(
    State(manager): Manager,
    Path(agent_id): AgentId,
    RawQuery(query): RawQuery,
) -> Response {
    let goal = query_param(&query.unwrap_or_default(), "goal").unwrap_or_default();
    let payload = object! {"goal": goal};
    let Some((queued, state)) = queue_for(&manager, &agent_id, "set_goal", &payload, |_| ()) else {
        return unknown_agent(&agent_id);
    };
    Action {
        agent_id: &agent_id,
        name: "set_goal",
        state: &state,
        result: object! {"goal": goal, "queued_command": queued},
    }
    .queued()
}

async fn set_directive(
    State(manager): Manager,
    Path(agent_id): AgentId,
    JsonBody(body): JsonBody,
) -> Response {
    let body = body.unwrap_or_default();
    let directive = body
        .get("directive")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let turns = as_int(body.get("turns"));
    let payload = object! {"directive": directive, "turns": turns};
    let queued = queue_for(&manager, &agent_id, "set_directive", &payload, |_| ());
    let Some((queued, state)) = queued else {
        return unknown_agent(&agent_id);
    };
    Action {
        agent_id: &agent_id,
        name: "set_directive",
        state: &state,
        result: object! {"directive": directive, "turns": turns, "queued_command": queued},
    }
    .queued()
}

async fn cancel_command(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    let outcome = {
        let now = manager.now();
        let mut fleet = lock(&manager.fleet);
        fleet.agents.get_mut(&agent_id).map(|agent| {
            let cancelled = commands::cancel(agent, "operator_cancelled", now);
            (cancelled, agent.state.clone())
        })
    };
    let Some((cancelled, state)) = outcome else {
        return unknown_agent(&agent_id);
    };
    let action = |result| Action {
        agent_id: &agent_id,
        name: "cancel_command",
        state: &state,
        result,
    };
    let Some(cancelled) = cancelled else {
        return action(object! {"cancelled": false, "reason": "no_pending_command"})
            .respond("manager", false, false);
    };
    manager.broadcast_status();
    action(object! {"cancelled": true, "cancelled_command": cancelled}).applied()
}

fn set_paused(manager: &AgentManager, agent_id: &str, action: &str, paused: bool) -> Response {
    let queued = queue_for(manager, agent_id, action, &Object::new(), |agent| {
        agent.paused = paused;
    });
    let Some((queued, state)) = queued else {
        return unknown_agent(agent_id);
    };
    manager.broadcast_status();
    Action {
        agent_id,
        name: action,
        state: &state,
        result: object! {"paused": paused, "queued_command": queued},
    }
    .queued()
}

async fn pause(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    set_paused(&manager, &agent_id, "pause", true)
}

async fn resume(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    set_paused(&manager, &agent_id, "resume", false)
}

async fn restart(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    let mut config = None;
    let queued = queue_for(&manager, &agent_id, "restart", &Object::new(), |agent| {
        agent.paused = false;
        config = agent.config.clone().filter(|c| !c.is_empty());
    });
    let Some((queued, state)) = queued else {
        return unknown_agent(&agent_id);
    };
    if let Some(config) = config {
        manager.restart_in_background(&agent_id, config);
    }
    manager.broadcast_status();
    Action {
        agent_id: &agent_id,
        name: "restart",
        state: &state,
        result: object! {"queued_command": queued},
    }
    .queued()
}

async fn remove(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    let finished = {
        let mut fleet = lock(&manager.fleet);
        let Some(agent) = fleet.agents.get(&agent_id) else {
            return unknown_agent(&agent_id);
        };
        let is_running = !agent.is_terminal() && fleet.processes.contains_key(&agent_id);
        if !is_running && !fleet.is_coming(&agent_id) {
            Some(fleet.processes.remove(&agent_id))
        } else {
            None
        }
    };
    let outcome = if let Some(process) = finished {
        // A worker can say that it has finished before its process has.
        if let Some(process) = process {
            manager
                .stop_process(&agent_id, process.as_ref(), STOP_TIMEOUT)
                .await;
        }
        lock(&manager.fleet).agents.remove(&agent_id);
        manager.broadcast_status();
        "removed"
    } else {
        manager.kill_agent(&agent_id).await;
        let mut fleet = lock(&manager.fleet);
        fleet.desired_agents = fleet.desired_agents.saturating_sub(1);
        "killed"
    };
    let desired = lock(&manager.fleet).desired_agents;
    let mut result = object! {"desired_agents": desired};
    result.insert(outcome.to_owned(), json!(agent_id));
    Action {
        agent_id: &agent_id,
        name: "remove",
        state: "removed",
        result,
    }
    .applied()
}

async fn events(State(manager): Manager, Path(agent_id): AgentId) -> Response {
    let Some(agent) = lock(&manager.fleet).agents.get(&agent_id).cloned() else {
        let error = format!("Agent {agent_id} not found");
        let body = object! {"error": error, "events": []};
        return with_status(StatusCode::NOT_FOUND, body);
    };
    let mut events: Vec<(f64, Object)> = agent
        .recent_actions
        .iter()
        .map(|action| {
            let time = as_float(action.get("time"));
            let kind = action.get("action").filter(|a| !a.is_null());
            let event = object! {
                "timestamp": time,
                "type": "action",
                "action": kind.cloned().unwrap_or_else(|| json!("UNKNOWN")),
                "sector": action.get("sector"),
                "result": action.get("result"),
                "details": action.get("details"),
            };
            (time, event)
        })
        .collect();
    if let Some(time) = agent.error_timestamp.filter(|&t| t != 0.0) {
        let event = object! {
            "timestamp": time,
            "type": "error",
            "error_type": agent.error_type,
            "error_message": agent.error_message,
            "state": agent.state,
        };
        events.push((time, event));
    }
    if agent.last_update_time != 0.0 && agent.recent_actions.is_empty() {
        let time = agent.last_update_time;
        let event = object! {"timestamp": time, "type": "status_update", "state": agent.state};
        events.push((time, event));
    }
    events.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    events.truncate(MAX_EVENTS);
    let events: Vec<Object> = events.into_iter().map(|(_, event)| event).collect();
    ok(object! {"agent_id": agent_id, "state": agent.state, "events": events})
}
