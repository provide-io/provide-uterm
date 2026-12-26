// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/api/sessions/{session_id}/webhooks` (Go `routes_webhooks.go`, Python
//! `routes/webhooks.py`).

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get};
use serde_json::{json, Map, Value};

use crate::server::audit::{Audit, SourceIp};
use crate::server::{
    json_response, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody, PathId, PathIds,
    RouteGroup, WebhookManager, WebhookRejected, WebhookRequest,
};
use crate::serverauth::Capability;
use crate::serverconfig::{Secret, SessionDefinition};

pub(super) fn routes(group: RouteGroup) -> RouteGroup {
    group
        .route_of_every_method(
            "/api/sessions/{session_id}/webhooks",
            get(list).post(register),
        )
        .route(
            "/api/sessions/{session_id}/webhooks/{webhook_id}",
            delete(unregister),
        )
}

/// Whoever may change a session has a say in its webhooks, reading included:
/// their URLs can hold credentials.
async fn admit(
    state: &AppState,
    principal: &AuthPrincipal,
    session_id: &str,
) -> Result<Arc<SessionDefinition>, ApiError> {
    let allowed = state.mutable_session(principal, session_id, Capability::SessionUpdate);
    allowed.await
}

fn manager(state: &AppState) -> Result<&Arc<dyn WebhookManager>, ApiError> {
    state.webhooks.as_ref().ok_or_else(|| {
        ApiError::detail(
            StatusCode::SERVICE_UNAVAILABLE,
            "webhook manager not available",
        )
    })
}

fn rejected(error: WebhookRejected) -> ApiError {
    match error {
        WebhookRejected::Invalid(message) => ApiError::unprocessable(message),
        WebhookRejected::TooManyWatchers => ApiError::too_many_watchers(),
        WebhookRejected::PolicyUnavailable(cause) => ApiError::policy_unavailable(&cause),
    }
}

/// The event types wanted, each once; none for all of them. A list that no
/// event can match is refused: the webhook would never be called.
fn event_types(value: Option<&Value>) -> Result<Vec<String>, ApiError> {
    let sent = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(sent)) => sent.as_slice(),
        Some(_) => &[],
    };
    let name = |name: &Value| {
        name.as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    let types: Option<indexmap::IndexSet<String>> = sent.iter().map(name).collect();
    types
        .filter(|types| !types.is_empty())
        .map(|types| types.into_iter().collect())
        .ok_or_else(|| ApiError::unprocessable("event_types must be a list of event types"))
}

/// An optional text of the body.
fn text(value: Option<&Value>, refusal: &str) -> Result<Option<String>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ApiError::unprocessable(refusal)),
    }
}

async fn read(
    body: &Map<String, Value>,
    session_id: &str,
    state: &AppState,
) -> Result<WebhookRequest, ApiError> {
    let url = body
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| ApiError::unprocessable("url is required"))?;
    let manager = manager(state)?;
    manager.validate_url(url).await.map_err(rejected)?;
    let event_types = event_types(body.get("event_types"))?;
    let pattern = text(body.get("pattern"), "invalid pattern: not a string")?;
    if let Some(pattern) = &pattern {
        manager.validate_pattern(pattern).map_err(rejected)?;
    }
    Ok(WebhookRequest {
        session_id: session_id.to_owned(),
        url: url.to_owned(),
        event_types,
        pattern,
        secret: text(body.get("secret"), "secret must be a string")?.map(Secret::new),
        reader: None,
    })
}

async fn register(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    PathId(session_id): PathId,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let body = body.object(BodyShape::Dict)?;
    let session = admit(&state, &principal, &session_id).await?;
    let mut request = read(&body, &session_id, &state).await?;
    request.reader = Some(state.reader(&principal, &session).await);
    let manager = manager(&state)?;
    let webhook = manager.register(request).await.map_err(rejected)?;
    let id = webhook.get("webhook_id").and_then(Value::as_str);
    // Looking the address up takes time, in which the session may have gone or
    // changed hands, or another one may have taken its id.
    let refused = match admit(&state, &principal, &session_id).await {
        Ok(now) if now.created_at == session.created_at => None,
        Ok(_) => Some(ApiError::unknown_session(&session_id)),
        Err(refused) => Some(refused),
    };
    if let Some(refused) = refused {
        manager.unregister(id.unwrap_or_default()).await;
        return Err(refused);
    }
    Audit {
        action: "webhook.register",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &session_id,
        session_tenant_id: session.tenant_id.as_deref(),
        source: &source,
        detail: json!({"webhook_id": id}),
    }
    .record(&state)
    .await;
    Ok(json_response(StatusCode::OK, &webhook.into()))
}

async fn list(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(session_id): PathId,
) -> Result<Response, ApiError> {
    admit(&state, &principal, &session_id).await?;
    let webhooks = manager(&state)?.list(&session_id);
    Ok(json_response(
        StatusCode::OK,
        &json!({"webhooks": webhooks}),
    ))
}

async fn unregister(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    ids: PathIds,
) -> Result<Response, ApiError> {
    let (session_id, webhook_id) = (ids.get("session_id")?, ids.get("webhook_id")?);
    let session = admit(&state, &principal, session_id).await?;
    let manager = manager(&state)?;
    // One of another session is as unknown as one that never was.
    let webhook = manager.get(webhook_id);
    let mine = webhook.is_some_and(|webhook| {
        webhook.get("session_id").and_then(Value::as_str) == Some(session_id)
    });
    if !mine || !manager.unregister(webhook_id).await {
        return Err(ApiError::not_found(format!(
            "unknown webhook: {webhook_id}"
        )));
    }
    Audit {
        action: "webhook.unregister",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id,
        session_tenant_id: session.tenant_id.as_deref(),
        source: &source,
        detail: json!({"webhook_id": webhook_id}),
    }
    .record(&state)
    .await;
    Ok(json_response(
        StatusCode::OK,
        &json!({"ok": true, "webhook_id": webhook_id}),
    ))
}
