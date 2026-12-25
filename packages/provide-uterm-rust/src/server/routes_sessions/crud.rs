// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One session: created, read, changed, deleted.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Value};

use super::status_of;
use crate::pycompat::str_value;
use crate::server::audit::{Audit, SourceIp};
use crate::server::registry::RegistryError;
use crate::server::{
    json_of, json_response, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody, PathId,
    SESSION_FAILED,
};
use crate::serverauth::Capability;

/// What a failed creation means to the client.
pub(super) fn not_created(session_id: &str, error: &RegistryError) -> ApiError {
    match error {
        RegistryError::Internal(cause) => {
            ApiError::internal("create_session", cause, SESSION_FAILED)
        }
        other => ApiError::from_registry(session_id, other),
    }
}

pub(super) async fn create(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let mut payload = body.object(BodyShape::Dict)?;
    if !state.authz.can_create_session(&principal).await {
        return Err(ApiError::insufficient());
    }
    if !state.authz.is_admin(&principal).await {
        let subject = Value::from(principal.subject_id.as_str());
        let owner = payload.get("owner");
        if owner.is_some_and(|owner| !owner.is_null() && *owner != subject) {
            return Err(ApiError::forbidden(
                "owner must match authenticated subject",
            ));
        }
        payload.insert("owner".to_owned(), subject);
    }
    let named = payload.get("session_id").map(str_value).unwrap_or_default();
    let status = state.registry.create(payload).await;
    let status = status.map_err(|error| not_created(&named, &error))?;
    Audit {
        action: "session.create",
        principal: &principal.subject_id,
        session_id: &status.session_id,
        source: &source,
        detail: json!({}),
    }
    .record(&state)
    .await;
    json_of(StatusCode::OK, &status)
}

pub(super) async fn read(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    state.readable_session(&principal, &id).await?;
    status_of(&id, state.registry.status(&id).await)
}

pub(super) async fn update(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let changes = body.object(BodyShape::Dict)?;
    state
        .mutable_session(&principal, &id, Capability::SessionUpdate)
        .await?;
    if changes.contains_key("owner") && !state.authz.is_admin(&principal).await {
        return Err(ApiError::forbidden(
            "admin privileges required to reassign owner",
        ));
    }
    status_of(&id, state.registry.update(&id, changes).await)
}

/// Deletes a session and the tunnel credentials bound to its id, which would
/// otherwise open a later session of the same name. The cutoffs of its share
/// viewers stay for the same reason.
pub(super) async fn remove(state: &AppState, session_id: &str) -> Result<(), ApiError> {
    let deleted = state.registry.delete(session_id).await;
    deleted.map_err(|error| ApiError::from_registry(session_id, &error))?;
    let _ = state.tunnels.delete_token(session_id);
    state.tunnels.discard_invites_for_session(session_id);
    Ok(())
}

pub(super) async fn delete(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    source: SourceIp,
) -> Result<Response, ApiError> {
    state
        .mutable_session(&principal, &id, Capability::SessionDelete)
        .await?;
    remove(&state, &id).await?;
    Audit {
        action: "session.delete",
        principal: &principal.subject_id,
        session_id: &id,
        source: &source,
        detail: json!({}),
    }
    .record(&state)
    .await;
    Ok(json_response(StatusCode::OK, &json!({"ok": true})))
}
