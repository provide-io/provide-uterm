// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `manager` — the External Management Tier (`uterm-manager`): a service that
//! spawns and supervises a fleet of worker processes, tracks their status and
//! a JSONL timeseries, and exposes the REST API operators and workers use.
//!
//! Port of the Go `manager` package and of the Python
//! `provide.uterm.manager`. Where the two differ the module follows Python;
//! the HTTP routes, status codes and JSON shapes are the Go port's.
//!
//! Go splits the coordinator (`AgentManager`) and the process supervisor
//! (`AgentProcessManager`) into two types that point at each other. Here they
//! are one type, [`AgentManager`], whose supervisor half lives in the
//! `process`, `swarm` and `monitor` submodules.
//!
//! # Processes
//!
//! Every worker is started from an argv (never a shell) as the leader of its
//! own process group, and is stopped by signalling that group. Dropping a
//! handle kills the group, and [`run`] stops the whole fleet before it
//! returns, so no worker outlives the manager.

mod app;
mod auth;
mod commands;
mod config;
mod core;
mod gate;
mod handle;
mod http;
mod log;
mod models;
mod monitor;
mod process;
mod routes_agent;
mod routes_fleet;
mod sandbox;
mod server;
mod swarm;
mod timeseries;
mod tools;
mod validate;

#[cfg(test)]
mod tests;

pub use app::{create_manager_app, ManagerApp, ManagerError};
pub use auth::{
    derive_agent_token, extract_request_token, extract_self_report_agent_id, is_loopback_bind,
    setup_auth, AuthPolicy, RequestToken, ALLOW_UNAUTH_ENV_VAR,
};
pub use config::{ConfigError, Environment, ManagerConfig, MAX_AGENTS_LIMIT, MAX_CONFIG_BYTES};
pub use core::{AgentManager, Clock, ManagerOptions, SinkError, SinkId, StatusSink};
pub use gate::{AgentSpawnPolicyGate, GateError, NoOpSpawnPolicyGate, WebhookSpawnPolicyGate};
pub use handle::{GroupSignal, ManagedProcess, ProcessHandle, WaitTimeout};
pub use http::{decode_json_map, MAX_BODY_BYTES};
pub use models::{AgentStatus, InvalidBatch, SpawnBatchRequest, SwarmStatus};
pub use process::{
    default_spawn_command, parse_agent_index, parse_worker_config, SpawnCommand, SpawnError,
    WorkerRegistryEntry,
};
pub use sandbox::{validate_config_path, ConfigPathRejected, CONFIG_DIR_ENV_VAR};
pub use server::{run, run_until, serve, RunError};
pub use swarm::SwarmOutcome;
pub use timeseries::{trim_to_latest_epoch, TimeseriesManager, TimeseriesPlugin};
pub use tools::{ManagerTools, TOOL_COUNT};

use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// A boxed future, for the object-safe async traits in this module.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Locks `mutex`, taking the data even if another holder panicked: every
/// critical section here leaves its data consistent at each step.
fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The wall clock as Python's `time.time()` reports it.
fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}
