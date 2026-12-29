// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is done to a running session.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};

use super::status_of;
use crate::pycompat::{str_value, strip};
use crate::server::audit::{Audit, SourceIp};
use crate::server::{
    json_response, ApiError, AppState, AuthPrincipal, BodyShape, Invalid, JsonBody, PathId,
    SessionAnnotation,
};
use crate::serverauth::Capability;

const SEVERITIES: [&str; 4] = ["info", "warning", "high", "critical"];

pub(super) async fn connect(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    let connect = Capability::SessionConnect;
    state.mutable_session(&principal, &id, connect).await?;
    status_of(&id, state.registry.start(&id).await)
}

/// Whoever may start a session may stop it.
pub(super) async fn disconnect(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    let connect = Capability::SessionConnect;
    state.mutable_session(&principal, &id, connect).await?;
    status_of(&id, state.registry.stop(&id).await)
}

pub(super) async fn restart(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    let connect = Capability::SessionConnect;
    state.mutable_session(&principal, &id, connect).await?;
    status_of(&id, state.registry.restart(&id).await)
}

pub(super) async fn clear(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    let clear = Capability::SessionClear;
    state.mutable_session(&principal, &id, clear).await?;
    status_of(&id, state.registry.clear(&id).await)
}

/// The fields that are not text, in a body that holds nothing else.
fn not_text(body: &Map<String, Value>) -> Vec<Invalid> {
    let wrong = body.iter().filter(|(_, value)| !value.is_string());
    wrong
        .map(|(name, value)| Invalid {
            kind: "string_type",
            loc: vec!["body".into(), name.as_str().into()],
            msg: "Input should be a valid string".to_owned(),
            input: value.clone(),
            ctx: None,
        })
        .collect()
}

pub(super) async fn set_mode(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let body = body.object(BodyShape::Dict)?;
    let invalid = not_text(&body);
    if !invalid.is_empty() {
        return Err(ApiError::invalid(&invalid));
    }
    let set_mode = Capability::SessionMode;
    state.drivable_session(&principal, &id, set_mode).await?;
    let mode = body.get("input_mode").and_then(Value::as_str);
    let mode = mode.unwrap_or_default();
    if !matches!(mode, "open" | "hijack") {
        return Err(ApiError::unprocessable(
            "input_mode must be 'open' or 'hijack'",
        ));
    }
    status_of(&id, state.registry.set_mode(&id, mode).await)
}

pub(super) async fn annotate(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
    source: SourceIp,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let body = body.object(BodyShape::Dict)?;
    let update = Capability::SessionUpdate;
    let session = state.mutable_session(&principal, &id, update).await?;
    let text = |name: &str| body.get(name).map(str_value);
    let bad = |message: String| ApiError::detail(StatusCode::BAD_REQUEST, message);
    let label = text("label").unwrap_or_default();
    let label = strip(&label);
    if label.is_empty() {
        return Err(ApiError::unprocessable("label is required"));
    }
    let severity = text("severity").unwrap_or_else(|| "info".to_owned());
    if !SEVERITIES.contains(&severity.as_str()) {
        return Err(bad(format!("invalid severity: {severity}")));
    }
    let annotation = SessionAnnotation {
        label: label.to_owned(),
        description: text("description").unwrap_or_default(),
        severity,
        principal: principal.subject_id.clone(),
    };
    let data = annotation.data();
    // Recorded first, then published to whoever is watching. The hub's copy is
    // redacted, so that is the one audited.
    let recorded = state.registry.annotate(&id, annotation).await;
    let (ts, _) = recorded.map_err(|error| ApiError::from_registry(&id, &error))?;
    let event = state.hub.append_event(&id, "annotation", data);
    Audit {
        action: "session.annotate",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &id,
        session_tenant_id: session.tenant_id.as_deref(),
        source: &source,
        detail: event.get("data").cloned().unwrap_or_default(),
    }
    .record(&state)
    .await;
    let seq = event.get("seq").cloned().unwrap_or_else(|| 0.into());
    Ok(json_response(
        StatusCode::OK,
        &json!({"ts": ts, "seq": seq}),
    ))
}

pub(super) async fn analyze(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    let session = state.readable_session_without_link(&principal, &id).await?;
    // It gives the session's worker something to do, which is more than watching.
    if !state.authz.belongs(&principal, &session).await {
        return Err(ApiError::insufficient());
    }
    let analysis = state.registry.analyze(&id).await;
    let mut analysis = analysis.map_err(|error| ApiError::from_registry(&id, &error))?;
    // The registry says more; the answer is the connector's text alone.
    let text = analysis.shift_remove("analysis");
    let text = text.unwrap_or_else(|| "connector offline".into());
    let body = json!({"session_id": id, "analysis": text});
    Ok(json_response(StatusCode::OK, &body))
}
