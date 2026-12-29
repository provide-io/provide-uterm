// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One session: created, read, changed, deleted.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Value};

use super::{refuse_tenant, require_set_up, status_of};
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
    let kind = payload.get("connector_type").map(str_value);
    let kind = kind.unwrap_or_default();
    if !state.authz.can_create_session(&principal).await
        || !state.authz.can_use_connector(&principal, &kind).await
    {
        return Err(ApiError::insufficient());
    }
    require_set_up(&state, &principal, &kind).await?;
    refuse_tenant(&payload)?;
    let tenant = principal.tenant_id.as_deref();
    payload.insert("tenant_id".to_owned(), tenant.into());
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
    let named = payload.get("session_id").filter(|id| !id.is_null());
    let named = named.map(str_value);
    let named = named.ok_or_else(|| ApiError::unprocessable("session_id is required"))?;
    let status = state.registry.create(payload).await;
    let status = status.map_err(|error| not_created(&named, &error))?;
    Audit {
        action: "session.create",
        principal: &principal.subject_id,
        tenant_id: tenant,
        session_id: &status.session_id,
        session_tenant_id: tenant,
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
    let session = state.readable_session(&principal, &id).await?;
    let status = state.registry.status(&id).await;
    let mut status = status.map_err(|error| ApiError::from_registry(&id, &error))?;
    if !state.authz.reaches(&principal, &session).await {
        status.hide_owner();
    }
    json_of(StatusCode::OK, &status)
}

pub(super) async fn update(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    source: SourceIp,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let changes = body.object(BodyShape::Dict)?;
    let before = state
        .mutable_session(&principal, &id, Capability::SessionUpdate)
        .await?;
    if changes.contains_key("connector_config") {
        require_set_up(&state, &principal, &before.connector_type).await?;
    }
    refuse_tenant(&changes)?;
    if changes.contains_key("owner") && !state.authz.is_admin(&principal).await {
        return Err(ApiError::forbidden(
            "admin privileges required to reassign owner",
        ));
    }
    let updated = state.registry.update(&id, changes).await;
    // Also when something after the change failed: the owner is the new one.
    if let Some(after) = state.registry.definition(&id).await {
        if after.created_at == before.created_at && after.owner != before.owner {
            Audit {
                action: "session.owner_change",
                principal: &principal.subject_id,
                tenant_id: principal.tenant_id.as_deref(),
                session_id: &id,
                session_tenant_id: after.tenant_id.as_deref(),
                source: &source,
                detail: json!({"from": before.owner, "to": after.owner}),
            }
            .record(&state)
            .await;
        }
    }
    status_of(&id, updated)
}

/// Deletes a session.
pub(super) async fn remove(state: &AppState, session_id: &str) -> Result<(), ApiError> {
    let deleted = state.remove_session(session_id).await;
    deleted.map_err(|error| ApiError::from_registry(session_id, &error))
}

pub(super) async fn delete(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    source: SourceIp,
) -> Result<Response, ApiError> {
    let session = state
        .mutable_session(&principal, &id, Capability::SessionDelete)
        .await?;
    remove(&state, &id).await?;
    Audit {
        action: "session.delete",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &id,
        session_tenant_id: session.tenant_id.as_deref(),
        source: &source,
        detail: json!({}),
    }
    .record(&state)
    .await;
    Ok(json_response(StatusCode::OK, &json!({"ok": true})))
}
