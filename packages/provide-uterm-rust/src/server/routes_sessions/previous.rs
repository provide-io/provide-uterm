// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Capture sessions that have ended: who may read one, and an admin's change
//! of its owner or visibility.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};

use super::blocking;
use crate::capturestate::{CaptureRecord, CaptureStateStore, PreviousChanges};
use crate::hub::BrowserConn;
use crate::pycompat::loads;
use crate::server::audit::{Audit, SourceIp};
use crate::server::body::read_body;
use crate::server::{
    json_of, json_response, ApiError, AppState, AuthPrincipal, SessionId, MAX_BODY_BYTES,
    SERVER_FAILED,
};
use crate::serverauth::{Capability, Principal, Role};
use crate::serverconfig::{
    ConfigError, ConfigValue, ConnectorTypes, SessionDefinition, Visibility,
};

/// What the caller is, whatever the session. Asked of the authorization
/// provider once a request, not once a record.
struct Standing<'a> {
    /// An admin of the whole server who may take over a session.
    admin: bool,
    /// The one session the caller is such an admin of.
    admin_of: Option<&'a str>,
    operator: bool,
}

impl<'a> Standing<'a> {
    async fn of(state: &AppState, principal: &'a Principal) -> Self {
        let authz = &state.authz;
        let hijack = Capability::SessionHijack;
        let can_take_over = authz.has_capability(principal, hijack).await;
        let scope = principal.admin_session_scope.as_deref();
        let scope = scope.filter(|_| principal.roles.contains(&Role::Admin));
        Self {
            admin: can_take_over && authz.is_admin(principal).await,
            admin_of: scope.filter(|_| can_take_over),
            operator: authz.has_role(principal, Role::Operator),
        }
    }
}

fn is_share(principal: &Principal) -> bool {
    principal.subject_id.starts_with("share:")
}

/// Whether the caller may read an ended session: its owner, its admin, or an
/// operator if it is not private. Never someone who was only given a link, and
/// nobody of another tenant: that it was public then is for those who watched.
async fn may_read(
    state: &AppState,
    principal: &Principal,
    standing: &Standing<'_>,
    definition: &SessionDefinition,
) -> bool {
    let authz = &state.authz;
    if is_share(principal)
        || !authz.belongs(principal, definition).await
        || !authz.can_read_session(principal, definition).await
    {
        return false;
    }
    authz.is_owner(principal, definition).await
        || standing.admin
        || standing.admin_of == Some(definition.session_id.as_str())
        || (standing.operator && definition.visibility != Visibility::Private)
}

fn unknown(session_id: &str) -> ApiError {
    ApiError::not_found(format!("unknown previous session: {session_id}"))
}

/// The store and what it lists of a session. One of another tenant is answered
/// as one that is not there.
async fn listed(
    state: &AppState,
    principal: &Principal,
    session_id: &str,
) -> Result<(Arc<CaptureStateStore>, CaptureRecord), ApiError> {
    let store = state.capture_state.as_ref();
    let listed =
        store.and_then(|store| Some((Arc::clone(store), store.previous_summary(session_id)?)));
    let (store, kept) = listed.ok_or_else(|| unknown(session_id))?;
    if !state.authz.belongs(principal, &kept.definition).await {
        return Err(unknown(session_id));
    }
    Ok((store, kept))
}

pub(super) async fn list(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Response, ApiError> {
    let store = state.capture_state.as_ref();
    let kept = store.map(|store| store.previous_sessions());
    let kept = kept.unwrap_or_default();
    let mut sessions = Vec::new();
    if !kept.is_empty() {
        let standing = Standing::of(&state, &principal).await;
        for record in kept {
            if may_read(&state, &principal, &standing, &record.definition).await {
                sessions.push(record.summary());
            }
        }
    }
    let sessions = serde_json::to_value(sessions)
        .map_err(|error| ApiError::internal("encode_response", &error, SERVER_FAILED))?;
    let body = json!({"sessions": sessions});
    Ok(json_response(StatusCode::OK, &body))
}

pub(super) async fn read(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    SessionId(id): SessionId,
) -> Result<Response, ApiError> {
    let (store, kept) = listed(&state, &principal, &id).await?;
    let standing = Standing::of(&state, &principal).await;
    if !may_read(&state, &principal, &standing, &kept.definition).await {
        return Err(ApiError::insufficient());
    }
    // The file may have gone since it was listed.
    let name = id.clone();
    let record = blocking("read_previous_session", move || {
        store.previous_session(&name)
    });
    let record = record.await?.ok_or_else(|| unknown(&id))?;
    let mut texts = vec![record.screen.clone().unwrap_or_default()];
    texts.extend(record.scrollback.iter().cloned());
    let recipient = BrowserConn::recipient(Some(state.hub_principal(&principal)));
    let texts = state
        .hub
        .redact_texts_for_recipient(&id, &texts, &recipient);
    // The unredacted screen is never the fallback.
    let mut texts = texts
        .await
        .map_err(|error| ApiError::policy_unavailable(&error))?
        .into_iter();
    let summary = serde_json::to_value(record.summary())
        .map_err(|error| ApiError::internal("encode_response", &error, SERVER_FAILED))?;
    let Value::Object(mut body) = summary else {
        return Err(unknown(&id));
    };
    body.insert("screen".to_owned(), texts.next().unwrap_or_default().into());
    let scrollback: Vec<Value> = texts.map(Value::from).collect();
    body.insert("scrollback".to_owned(), scrollback.into());
    Ok(json_response(StatusCode::OK, &Value::Object(body)))
}

/// The changes a body asks for, if they are an owner and a visibility that a
/// live session would take.
fn changes(
    definition: &SessionDefinition,
    body: &Map<String, Value>,
) -> Result<PreviousChanges, ApiError> {
    let known = |name: &String| name == "owner" || name == "visibility";
    if body.is_empty() || !body.keys().all(known) {
        return Err(ApiError::unprocessable(
            "a previous session takes owner and/or visibility, nothing else",
        ));
    }
    if body.get("owner").is_some_and(|owner| !owner.is_string()) {
        return Err(ApiError::unprocessable("owner must be a string"));
    }
    let ConfigValue::Table(mut table) = definition.to_value() else {
        return Err(ApiError::unprocessable("invalid request body"));
    };
    for (name, value) in body {
        table.insert(name.clone(), ConfigValue::from(value));
    }
    // It was built by a connector that may not be in this server's list.
    let known = ConnectorTypes::default();
    let changed = SessionDefinition::from_value(&ConfigValue::Table(table), &known);
    let changed = changed.map_err(|error| ApiError::unprocessable(refusal(&error)))?;
    Ok(PreviousChanges {
        owner: changed.owner.filter(|_| body.contains_key("owner")),
        visibility: body
            .contains_key("visibility")
            .then_some(changed.visibility),
    })
}

/// The first refusal in the reference's words, without saying where.
fn refusal(error: &ConfigError) -> String {
    let ConfigError::Invalid(details) = error else {
        return error.to_string();
    };
    let message = details.first().map_or("", |detail| &detail.message);
    let message = message.strip_prefix("Value error, ").unwrap_or(message);
    message.to_owned()
}

/// Whether the caller may set an ended session's owner and visibility: an
/// admin by the listing's measure whom the live change is open to as well. So
/// a token that is not allowed to read the session cannot make itself its
/// owner and read it then.
async fn may_update(
    state: &AppState,
    principal: &Principal,
    definition: &SessionDefinition,
) -> bool {
    if is_share(principal) || !Standing::of(state, principal).await.admin {
        return false;
    }
    let update = Capability::SessionUpdate;
    let authz = &state.authz;
    authz
        .can_mutate_session(principal, definition, update)
        .await
}

pub(super) async fn update(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    SessionId(id): SessionId,
    source: SourceIp,
    request: Request,
) -> Result<Response, ApiError> {
    let (store, kept) = listed(&state, &principal, &id).await?;
    if !may_update(&state, &principal, &kept.definition).await {
        return Err(ApiError::forbidden("admin privileges required"));
    }
    // Read only now, so that nobody learns from a bad body what they may not.
    let invalid = || ApiError::unprocessable("invalid request body");
    // Whatever its content type: no foreign page can send a PATCH unasked.
    let body = read_body(request.into_body(), MAX_BODY_BYTES).await?;
    let body = std::str::from_utf8(&body).ok();
    let Some(Value::Object(body)) = body.and_then(|body| loads(body).ok()) else {
        return Err(invalid());
    };
    let changes = changes(&kept.definition, &body)?;
    let name = id.clone();
    let updated = blocking("update_previous_session", move || {
        store.update_previous(&name, &changes)
    });
    let record = updated.await?.map_err(|_| {
        // The store has logged why.
        ApiError::detail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "previous session not saved",
        )
    })?;
    let record = record.ok_or_else(|| unknown(&id))?;
    Audit {
        action: "previous_session.update",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &id,
        session_tenant_id: kept.definition.tenant_id.as_deref(),
        source: &source,
        detail: Value::Object(body),
    }
    .record(&state)
    .await;
    json_of(StatusCode::OK, &record.summary())
}
