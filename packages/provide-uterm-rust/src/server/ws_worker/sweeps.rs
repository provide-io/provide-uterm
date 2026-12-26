// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Maintenance that nothing else triggers: workers nobody uses, records past
//! their keep time. Approvals and tunnel tokens expire in their own groups.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::future::BoxFuture;
use futures_util::FutureExt as _;

use crate::capturestate::PRUNE_INTERVAL_S;
use crate::server::routes::{BackgroundLoop, RouteGroup};
use crate::server::state::AppState;
use crate::server::{log_error, log_info, SessionLifecycle, SessionStatus};
use crate::serverconfig::RecordingStoreType;

const IDLE_SESSIONS: Duration = Duration::from_secs(60);
const EXPIRED_SESSIONS: Duration = Duration::from_secs(300);
const RECORDINGS: Duration = Duration::from_secs(300);

type Sweep = fn(AppState) -> BoxFuture<'static, ()>;

/// Runs `sweep` every `interval`, first after one has passed, until the server
/// stops.
fn every(interval: Duration, sweep: Sweep) -> BackgroundLoop {
    Arc::new(move |state, mut stop| {
        async move {
            let sweeping = async {
                loop {
                    tokio::time::sleep(interval).await;
                    sweep(state.clone()).await;
                }
            };
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => {}
                () = sweeping => {}
            }
        }
        .boxed()
    })
}

pub(super) fn add(group: RouteGroup) -> RouteGroup {
    group
        .background(every(IDLE_SESSIONS, |state| idle_sessions(state).boxed()))
        .background(every(EXPIRED_SESSIONS, |state| {
            expired_sessions(state).boxed()
        }))
        .background(every(RECORDINGS, |state| recordings(state).boxed()))
        .background(every(Duration::from_secs_f64(PRUNE_INTERVAL_S), |state| {
            previous_sessions(state).boxed()
        }))
        .background(Arc::new(|state, stop| reap_loop(state, stop).boxed()))
        .background(Arc::new(|state, stop| audit_loop(state, stop).boxed()))
}

#[allow(clippy::cast_precision_loss)] // Seconds far below 2^53.
fn seconds(value: i64) -> f64 {
    value as f64
}

/// Disconnects workers nobody has used for the configured time.
pub(super) async fn idle_sessions(state: AppState) {
    let timeout_s = state.config.session_idle_timeout_s;
    if timeout_s <= 0 {
        return;
    }
    for (worker_id, _) in state.hub.get_idle_candidates(seconds(timeout_s)) {
        log_info(&format!("session_idle_timeout worker_id={worker_id}"));
        if let Err(error) = state.hub.disconnect_worker(&worker_id).await {
            log_error(&format!(
                "session_idle_timeout_error worker_id={worker_id} error={error}"
            ));
        }
    }
}

/// Whether a session stopped `retention_s` seconds before `now` or earlier.
pub(super) fn is_expired(status: &SessionStatus, now: f64, retention_s: f64) -> bool {
    status.lifecycle_state == SessionLifecycle::Stopped
        && status.stopped_at.is_some_and(|at| now - at >= retention_s)
}

/// Removes sessions that stopped longer ago than they are kept.
pub(super) async fn expired_sessions(state: AppState) {
    let retention_s = state.config.session_retention_s;
    if retention_s <= 0 {
        return;
    }
    let now = state.clock.wall();
    for item in state.registry.list().await {
        if !is_expired(&item.status, now, seconds(retention_s)) {
            continue;
        }
        let id = &item.status.session_id;
        match state.registry.delete(id).await {
            Ok(()) => log_info(&format!("session_retention_sweep session_id={id}")),
            Err(error) => log_error(&format!(
                "session_retention_sweep_error session_id={id} error={error}"
            )),
        }
    }
}

/// Deletes the recordings in `directory` last written `retention_s` seconds
/// before `now` or earlier, but for the files `kept`. Nobody but the server
/// writes there.
pub(super) fn delete_recordings(
    directory: &Path,
    retention_s: f64,
    now: SystemTime,
    kept: &HashSet<String>,
) {
    // Absent until the first recording.
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let modified = entry
            .metadata()
            .ok()
            .filter(fs::Metadata::is_file)
            .and_then(|metadata| metadata.modified().ok());
        let age = modified.and_then(|modified| now.duration_since(modified).ok());
        if path
            .extension()
            .is_none_or(|extension| extension != "jsonl")
            || age.is_none_or(|age| age.as_secs_f64() < retention_s)
            || entry
                .file_name()
                .to_str()
                .is_some_and(|name| kept.contains(name))
        {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => log_info(&format!(
                "recording_retention_sweep path={}",
                path.display()
            )),
            Err(error) => log_error(&format!(
                "recording_retention_sweep_error path={} error={error}",
                path.display()
            )),
        }
    }
}

pub(super) async fn recordings(state: AppState) {
    let config = &state.config.recording;
    if config.retention_s <= 0 || config.store_type != RecordingStoreType::Local {
        return;
    }
    let (directory, retention_s) = (config.directory.clone(), seconds(config.retention_s));
    // A session that is alive holds its file open however long it is silent,
    // and would go on writing into one that nobody can open any more. One that
    // failed is between two attempts to connect.
    let sessions = state.registry.list().await;
    let alive = sessions
        .iter()
        .filter(|item| item.status.lifecycle_state != SessionLifecycle::Stopped);
    let kept: HashSet<String> = alive
        .map(|item| format!("{}.jsonl", item.status.session_id))
        .collect();
    let sweep = move || delete_recordings(&directory, retention_s, SystemTime::now(), &kept);
    if let Err(error) = tokio::task::spawn_blocking(sweep).await {
        log_error(&format!("recording_retention_sweep_error error={error}"));
    }
}

pub(super) async fn previous_sessions(state: AppState) {
    let Some(store) = state.capture_state.clone() else {
        return;
    };
    if !store.keeps_previous() {
        return;
    }
    if let Err(error) = tokio::task::spawn_blocking(move || store.prune()).await {
        log_error(&format!("previous_session_prune_error error={error}"));
    }
}

/// Deletes the control plane's rows that expired longer ago than they are kept.
pub(super) async fn reap(state: AppState) {
    let Some(engine) = state.control_plane.clone() else {
        return;
    };
    let retention_s = u32::try_from(state.config.control_plane.reap_retention_s);
    let (now, retention_s) = (state.clock.wall(), retention_s.unwrap_or(u32::MAX));
    let reaped = tokio::task::spawn_blocking(move || engine.reap(now, retention_s));
    match reaped.await {
        Ok(Ok(0)) => {}
        Ok(Ok(rows)) => log_info(&format!("control_plane_reap deleted_rows={rows}")),
        Ok(Err(error)) => log_error(&format!("control_plane_reap_error error={error}")),
        Err(error) => log_error(&format!("control_plane_reap_error error={error}")),
    }
}

async fn reap_loop(state: AppState, stop: tokio::sync::watch::Receiver<bool>) {
    let interval = state.config.control_plane.reap_interval_s;
    let interval = Duration::from_secs(u64::try_from(interval).unwrap_or(1).max(1));
    if state.control_plane.is_some() {
        every(interval, |state| reap(state).boxed())(state, stop).await;
    }
}

/// Judges how browsers type, if there is a gate that does.
async fn audit_loop(state: AppState, mut stop: tokio::sync::watch::Receiver<bool>) {
    if state.hub.config().behavioral_audit_gate.is_none() {
        return;
    }
    tokio::select! {
        _ = stop.wait_for(|stop| *stop) => {}
        () = state.hub.run_behavioral_audit_loop() => {}
    }
}
