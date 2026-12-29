// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sessions, previous sessions, connection profiles and the counters.
//!
//! Go: `routes_sessions*.go`, `routes_api.go`, `routes_previous_sessions*.go`,
//! `routes_profiles.go`.
//!
//! What a session's recording holds is served by the `routes_admin` group.
//!
//! # Differences from the reference
//!
//! - A caller has at most `max_connections_per_principal` long polls and event
//!   streams open together; one more is a 429.
//! - A screen the output policy cannot judge is a 503 on every route.

mod control;
mod crud;
mod events;
mod list;
mod metrics;
mod previous;
mod profiles;

use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Map, Value};

pub(super) use self::events::watch_filter;
use super::error::{json_of, ApiError, SERVER_FAILED};
use super::models::SessionStatus;
use super::registry::RegistryResult;
use super::routes::RouteGroup;
use super::state::AppState;
use crate::serverauth::Principal;

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    let sessions = get(list::list).post(crud::create).delete(list::bulk_delete);
    let session = get(crud::read).patch(crud::update).delete(crud::delete);
    let profile = get(profiles::read)
        .put(profiles::update)
        .delete(profiles::delete);
    RouteGroup::new(state)
        .route_of_every_method("/api/sessions", sessions)
        .route_of_every_method("/api/sessions/{session_id}", session)
        .route("/api/sessions/{session_id}/connect", post(control::connect))
        .route(
            "/api/sessions/{session_id}/disconnect",
            post(control::disconnect),
        )
        .route("/api/sessions/{session_id}/restart", post(control::restart))
        .route("/api/sessions/{session_id}/mode", post(control::set_mode))
        .route("/api/sessions/{session_id}/clear", post(control::clear))
        .route(
            "/api/sessions/{session_id}/annotate",
            post(control::annotate),
        )
        .route("/api/sessions/{session_id}/analyze", post(control::analyze))
        .route("/api/sessions/{session_id}/snapshot", get(events::snapshot))
        .route("/api/sessions/{session_id}/events", get(events::recent))
        .route(
            "/api/sessions/{session_id}/events/watch",
            get(events::watch),
        )
        .route("/api/previous-sessions", get(previous::list))
        .route(
            "/api/previous-sessions/{session_id}",
            get(previous::read).patch(previous::update),
        )
        .route_of_every_method("/api/profiles", get(profiles::list).post(profiles::create))
        .route_of_every_method("/api/profiles/{profile_id}", profile)
        .route(
            "/api/profiles/{profile_id}/connect",
            post(profiles::connect),
        )
        .route("/api/metrics", get(metrics::json))
        .route("/api/metrics/prometheus", get(metrics::prometheus))
}

/// Whose something is, the server says, by who makes it.
pub(super) fn refuse_tenant(payload: &Map<String, Value>) -> Result<(), ApiError> {
    if payload.contains_key("tenant_id") {
        return Err(ApiError::unprocessable(
            "tenant_id is server-assigned and cannot be supplied",
        ));
    }
    Ok(())
}

/// Refuses whoever may not say what a session of this kind runs. Asked before
/// anybody looks at what that is.
pub(super) async fn require_set_up(
    state: &AppState,
    principal: &Principal,
    connector_type: &str,
) -> Result<(), ApiError> {
    let may = state.authz.can_set_up_connector(principal, connector_type);
    if may.await {
        return Ok(());
    }
    Err(ApiError::forbidden(
        "only an admin of the server may run programs on it",
    ))
}

/// The answer to a call that leaves a session with a status.
fn status_of(
    session_id: &str,
    outcome: RegistryResult<SessionStatus>,
) -> Result<Response, ApiError> {
    let status = outcome.map_err(|error| ApiError::from_registry(session_id, &error))?;
    json_of(StatusCode::OK, &status)
}

/// Runs a call that waits for the disk.
async fn blocking<T: Send + 'static>(
    operation: &'static str,
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|error| ApiError::internal(operation, &error, SERVER_FAILED))
}
