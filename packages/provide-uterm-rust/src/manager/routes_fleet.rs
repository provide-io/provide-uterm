// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fleet routes: health, status, timeseries, spawning and swarm control.

use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use super::http::{error_response, ok, query_param, JsonBody};
use super::models::{object, truncate, Object, SpawnBatchRequest};
use super::sandbox::validate_config_path;
use super::{lock, log, AgentManager};

/// What a caller is told when an agent could not be started. The cause names
/// paths and system errors, so it goes to the log instead.
const SPAWN_FAILED: &str = "agent spawn failed; the manager log has the cause";
const DEFAULT_RECENT_ROWS: i64 = 200;
const DEFAULT_WINDOW_MINUTES: i64 = 120;

type Manager = State<Arc<AgentManager>>;

pub(super) fn routes() -> Router<Arc<AgentManager>> {
    Router::new()
        .route("/health", get(health))
        .route("/swarm/status", get(status))
        .route("/swarm/timeseries/info", get(timeseries_info))
        .route("/swarm/timeseries/recent", get(timeseries_recent))
        .route("/swarm/timeseries/summary", get(timeseries_summary))
        .route("/swarm/spawn", post(spawn))
        .route("/swarm/spawn-batch", post(spawn_batch))
        .route("/swarm/desired", post(set_desired))
        .route("/swarm/bust-respawn", post(set_bust_respawn))
        .route("/swarm/kill-all", post(kill_all))
        .route("/swarm/clear", post(clear))
        .route("/swarm/prune", post(prune))
        .route("/swarm/pause", post(pause))
        .route("/swarm/resume", post(resume))
}

async fn health() -> Response {
    ok(object! {"status": "ok"})
}

async fn status(State(manager): Manager) -> Response {
    ok(manager.swarm_status().to_map())
}

/// An integer parameter; one that is missing or malformed takes the default.
fn int_param(query: Option<&str>, name: &str, default: i64) -> i64 {
    query_param(query.unwrap_or_default(), name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// Runs a read of the sample file off the async threads.
async fn read_samples<F>(manager: Arc<AgentManager>, read: F) -> Object
where
    F: FnOnce(&AgentManager) -> Object + Send + 'static,
{
    tokio::task::spawn_blocking(move || read(&manager))
        .await
        .unwrap_or_default()
}

async fn timeseries_info(State(manager): Manager) -> Response {
    ok(manager.timeseries().info())
}

async fn timeseries_recent(State(manager): Manager, RawQuery(query): RawQuery) -> Response {
    let limit = int_param(query.as_deref(), "limit", DEFAULT_RECENT_ROWS);
    let body = read_samples(manager, move |manager| {
        let timeseries = manager.timeseries();
        object! {"rows": timeseries.recent(limit), "info": timeseries.info()}
    });
    ok(body.await)
}

async fn timeseries_summary(State(manager): Manager, RawQuery(query): RawQuery) -> Response {
    let window = int_param(query.as_deref(), "window_minutes", DEFAULT_WINDOW_MINUTES);
    ok(read_samples(manager, move |manager| manager.timeseries().summary(window)).await)
}

async fn spawn(State(manager): Manager, RawQuery(query): RawQuery) -> Response {
    let param = |name| query_param(query.as_deref().unwrap_or_default(), name).unwrap_or_default();
    let config_path = match manager.validate_config_path(&param("config_path")) {
        Ok(path) => path,
        Err(rejected) => {
            return error_response(StatusCode::BAD_REQUEST, rejected.public_message());
        }
    };
    let mut agent_id = param("agent_id");
    if agent_id.is_empty() {
        agent_id = manager.allocate_agent_id();
    }
    if let Err(error) = manager.spawn_agent(&config_path, &agent_id).await {
        log::warn(
            "swarm_spawn_failed",
            json!({"config_path": config_path, "agent_id": agent_id, "error": error.to_string()}),
        );
        return error_response(StatusCode::BAD_REQUEST, SPAWN_FAILED);
    }
    let pid = lock(&manager.fleet)
        .agents
        .get(&agent_id)
        .and_then(|a| a.pid);
    ok(object! {"agent_id": agent_id, "pid": pid})
}

impl AgentManager {
    /// Checks a config path against the sandbox and returns it resolved. The
    /// resolved path is the one to spawn from: the path as given could be
    /// pointed elsewhere by a symlink changed after the check.
    pub(super) fn validate_config_path(
        &self,
        config_path: &str,
    ) -> Result<String, super::ConfigPathRejected> {
        validate_config_path(
            config_path,
            &self.config.spawn_config_dir,
            &self.options.environment,
        )
    }

    /// Sets the fleet size to maintain. A deliberate change also clears the
    /// delay earlier failures earned.
    pub(super) fn set_desired(&self, count: usize) {
        lock(&self.fleet).desired_agents = count;
        lock(&self.supervisor.backoff).reset();
        self.sync_next_agent_index();
    }

    /// Starts a validated batch in the background, describing it.
    pub(super) async fn begin_batch(self: &Arc<Self>, batch: SpawnBatchRequest) -> Object {
        let total = batch.config_paths.len();
        let (group_size, group_delay) = (batch.group_size, batch.group_delay);
        let groups = total.div_ceil(group_size.max(1));
        #[allow(clippy::cast_precision_loss)] // Bounded by the fleet limit.
        let estimate = groups.saturating_sub(1) as f64 * group_delay;
        self.start_spawn_swarm(batch).await;
        self.set_desired(total);
        object! {
            "status": "spawning",
            "total_agents": total,
            "group_size": group_size,
            "group_delay": group_delay,
            "total_groups": groups,
            "estimated_time_seconds": estimate,
            "desired_agents": total,
        }
    }
}

async fn spawn_batch(State(manager): Manager, JsonBody(body): JsonBody) -> Response {
    let unprocessable = |message: &str| error_response(StatusCode::UNPROCESSABLE_ENTITY, message);
    let Some(body) = body else {
        return unprocessable("invalid request body");
    };
    let mut batch = match SpawnBatchRequest::from_map(&body) {
        Ok(batch) => batch,
        Err(error) => return unprocessable(&error.to_string()),
    };
    let max = manager.config.max_agents;
    if batch.config_paths.len() > max {
        return unprocessable(&format!("config_paths must not exceed max agents ({max})"));
    }
    for path in &mut batch.config_paths {
        *path = match manager.validate_config_path(path) {
            Ok(path) => path,
            Err(rejected) => {
                return error_response(StatusCode::BAD_REQUEST, rejected.public_message());
            }
        };
    }
    ok(manager.begin_batch(batch).await)
}

/// A number as the reference reads one: without its fraction, or written out.
fn whole_number(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_f64().map(truncate),
        Value::Bool(is_one) => Some(i64::from(*is_one)),
        Value::String(text) => {
            let text = text.trim();
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            let is_digit =
                |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            if !digits.split('_').all(is_digit) {
                return None;
            }
            // One too long for this is out of range all the same.
            let is_negative = text.starts_with('-');
            let largest = if is_negative { i64::MIN } else { i64::MAX };
            Some(text.replace('_', "").parse().unwrap_or(largest))
        }
        _ => None,
    }
}

async fn set_desired(State(manager): Manager, JsonBody(body): JsonBody) -> Response {
    let refuse = |message: &str| error_response(StatusCode::BAD_REQUEST, message);
    let count = match body.as_ref().map(|b| b.get("count")) {
        Some(None) => Some(0),
        Some(Some(count)) => whole_number(count),
        None => None,
    };
    let Some(count) = count else {
        return refuse("count must be an integer");
    };
    let Ok(count) = usize::try_from(count) else {
        return refuse("count must be >= 0");
    };
    let max = manager.config.max_agents;
    if count > max {
        return refuse(&format!("count must be <= max agents ({max})"));
    }
    manager.set_desired(count);
    ok(object! {"desired_agents": count})
}

async fn set_bust_respawn(State(manager): Manager, JsonBody(body): JsonBody) -> Response {
    let requested = body
        .and_then(|b| b.get("enabled").cloned())
        .as_ref()
        .and_then(Value::as_bool);
    let enabled = {
        let mut fleet = lock(&manager.fleet);
        fleet.bust_respawn = requested.unwrap_or(!fleet.bust_respawn);
        fleet.bust_respawn
    };
    manager.broadcast_status();
    ok(object! {"bust_respawn": enabled})
}

async fn kill_all(State(manager): Manager) -> Response {
    ok(manager.kill_all().await)
}

async fn clear(State(manager): Manager) -> Response {
    ok(manager.clear_swarm().await)
}

async fn prune(State(manager): Manager) -> Response {
    ok(manager.prune_dead().await)
}

async fn pause(State(manager): Manager) -> Response {
    ok(manager.pause_swarm())
}

async fn resume(State(manager): Manager) -> Response {
    ok(manager.resume_swarm())
}
