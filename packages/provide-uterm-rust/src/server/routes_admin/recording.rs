// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a session's recording (Go `server_recording.go`, Python
//! `routes/sessions.py`).
//!
//! The session's buffer is written out first, also before a download, which the
//! reference serves without its last seconds.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde_json::Value;

use super::file_response::Attachment;
use crate::recording::{Query, Store};
use crate::server::{
    json_response, ApiError, AppState, AuthPrincipal, PathId, QueryParams, RouteGroup,
    SERVER_FAILED,
};

/// How many entries a page has unless the caller says, and at most.
const DEFAULT_ENTRIES: i64 = 200;
const MAX_ENTRIES: i64 = 500;
/// The longest event name to filter by, in characters.
const MAX_EVENT_CHARS: usize = 100;

pub(super) fn routes(group: RouteGroup) -> RouteGroup {
    group
        .route("/api/sessions/{session_id}/recording", get(meta))
        .route("/api/sessions/{session_id}/recording/entries", get(entries))
        .route(
            "/api/sessions/{session_id}/recording/download",
            get(download),
        )
}

/// Refuses a caller who may not see the recording.
async fn admit(
    state: &AppState,
    principal: &AuthPrincipal,
    session_id: &str,
) -> Result<(), ApiError> {
    let definition = state.registry.definition(session_id).await;
    let definition = definition.ok_or_else(|| ApiError::unknown_session(session_id))?;
    if state.authz.can_read_recording(principal, &definition).await {
        Ok(())
    } else {
        Err(ApiError::insufficient())
    }
}

/// Has the session write out what it still buffers.
async fn flush(state: &AppState, session_id: &str) -> Result<(), ApiError> {
    let flushed = state.registry.flush_recording(session_id).await;
    flushed.map_err(|error| ApiError::from_registry(session_id, &error))
}

/// Asks the store, which does file I/O.
async fn ask<T, E>(
    state: &AppState,
    call: impl FnOnce(&dyn Store) -> Result<T, E> + Send + 'static,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let store = Arc::clone(&state.recording);
    let failed =
        |cause: &dyn std::fmt::Display| ApiError::internal("recording", cause, SERVER_FAILED);
    tokio::task::spawn_blocking(move || call(store.as_ref()))
        .await
        .map_err(|error| failed(&error))?
        .map_err(|error| failed(&error))
}

async fn meta(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    admit(&state, &principal, &id).await?;
    let status = state.registry.status(&id).await;
    let status = status.map_err(|error| ApiError::from_registry(&id, &error))?;
    flush(&state, &id).await?;
    let mut meta = ask(&state, move |store| store.recording_meta(&id))
        .await?
        .to_json();
    if let Some(meta) = meta.as_object_mut() {
        meta.insert("enabled".to_owned(), status.recording_enabled.into());
    }
    Ok(json_response(StatusCode::OK, &meta))
}

async fn entries(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    mut params: QueryParams,
) -> Result<Response, ApiError> {
    let limit = params.int("limit", DEFAULT_ENTRIES, 1, Some(MAX_ENTRIES));
    let from = params.int("offset", 0, 0, None);
    let query = Query {
        limit,
        offset: params.raw("offset").is_some().then_some(from),
        event: params.text("event", MAX_EVENT_CHARS),
    };
    params.check()?;
    admit(&state, &principal, &id).await?;
    flush(&state, &id).await?;
    let entries = ask(&state, move |store| store.get_entries(&id, &query)).await?;
    let entries: Vec<Value> = entries.into_iter().map(Value::Object).collect();
    Ok(json_response(StatusCode::OK, &entries.into()))
}

async fn download(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    admit(&state, &principal, &id).await?;
    flush(&state, &id).await?;
    let directory = state.config.recording.directory.clone();
    let file = ask(&state, move |store| {
        let path = store.get_path(&id)?;
        Ok::<_, crate::recording::RecordingError>(path.and_then(|path| open(&path, &directory)))
    });
    let file = file
        .await?
        .ok_or_else(|| ApiError::not_found("recording not available"))?;
    Ok(file.respond(&headers))
}

/// The recording at `path` if it is a file inside `directory` once every
/// symbolic link is followed: a store may not hand out anything else.
fn open(path: &Path, directory: &Path) -> Option<Attachment> {
    let name = path.file_name()?.to_str()?.to_owned();
    let real: PathBuf = path.canonicalize().ok()?;
    if !real.starts_with(directory.canonicalize().ok()?) {
        return None;
    }
    Attachment::open(&real, name, "application/json").ok()
}
