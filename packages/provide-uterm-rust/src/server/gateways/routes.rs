// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two doors of a gateway that are no socket, and the routes where people
//! register their SSH keys (Python `server/routes/{gateway,ssh_keys}.py`). A
//! server without gateways has none of them.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Extension;
use serde_json::{json, Map, Value};

use super::keys::{
    is_no_person, is_ordinary_sign_in, AddError, Given, SshKeys, MAX_KEY_LIFETIME_S,
    MIN_KEY_LIFETIME_S,
};
use super::logins::{GatewayLogin, GatewayLogins};
use crate::controlplane::{ControlPlaneError, SshKeyRecord};
use crate::server::audit::{Audit, SourceIp};
use crate::server::{
    json_response, ApiError, AppState, AuthPrincipal, BodyShape, JsonBody, QueryParams, RouteGroup,
    SERVER_FAILED,
};
use crate::serverauth::ssh_key_text::{
    clean_name, is_plain_text, parse_public_key, PublicKeyLine, MAX_KEY_NAME_CHARS,
};
use crate::serverauth::{Principal, Role, ANONYMOUS, API_KEY_HEADER};

const OWN_FIELDS: [&str; 2] = ["public_key", "name"];
/// What makes it a key for somebody else. All three are given, or none.
const GIVEN_FIELDS: [&str; 3] = ["subject", "role", "expires_in_s"];
const MAX_SUBJECT_CHARS: usize = 256;

/// What [`require_http`](crate::server::auth::require_http) found out about a
/// request with a pass. It is nobody at the door `key` for a key that opens
/// nothing.
#[derive(Debug, Clone)]
pub(in crate::server) struct ThroughGateway(pub(in crate::server) Option<Arc<GatewayLogin>>);

pub(in crate::server) fn routes(state: &AppState) -> RouteGroup {
    let group = RouteGroup::new(state);
    let Some(logins) = state.gateways.clone() else {
        return group;
    };
    let keys = || Extension(Arc::clone(&logins));
    let background = Arc::clone(&logins);
    group
        .route("/api/gateway/key", post(key))
        .route("/api/gateway/sessions", get(sessions))
        .route("/api/ssh-keys", get(list).post(add).layer(keys()))
        // A fingerprint may hold a slash.
        .route("/api/ssh-keys/{*fingerprint}", delete(remove).layer(keys()))
        .background(Arc::new(move |state, stop| {
            let logins = Arc::clone(&background);
            Box::pin(async move { logins.keep_rechecking(&state, stop).await })
        }))
}

/// Refuses whoever came without a pass, signed in or not.
fn through(
    login: Option<Extension<ThroughGateway>>,
) -> Result<Option<Arc<GatewayLogin>>, ApiError> {
    let login = login.ok_or_else(ApiError::unauthenticated)?;
    Ok(login.0 .0)
}

/// Whether the key would open anything now.
async fn key(login: Option<Extension<ThroughGateway>>) -> Result<Response, ApiError> {
    let known = through(login)?.is_some();
    Ok(json_response(StatusCode::OK, &json!({"known": known})))
}

/// Who the person is, and the sessions they may open.
async fn sessions(
    State(state): State<AppState>,
    login: Option<Extension<ThroughGateway>>,
) -> Result<Response, ApiError> {
    let login = through(login)?.ok_or_else(ApiError::unauthenticated)?;
    let principal = login.principal();
    let mut readable = Vec::new();
    for item in state.registry.list().await {
        let session = item.definition;
        if state.authz.can_read_session(&principal, &session).await {
            readable.push(session);
        }
    }
    readable.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    let shown = readable.iter().map(
        |session| json!({"session_id": session.session_id, "display_name": session.display_name}),
    );
    let answer = json!({
        "subject": principal.subject_id,
        "role": login.role.as_str(),
        "sessions": shown.collect::<Vec<_>>(),
    });
    Ok(json_response(StatusCode::OK, &answer))
}

fn shown(keys: &SshKeys, record: &SshKeyRecord) -> Value {
    let refused = keys.why_refused(Some(record));
    json!({
        "fingerprint": record.fingerprint,
        "public_key": record.public_key,
        "key_type": record.key_type,
        "name": record.name,
        "subject_id": record.subject_id,
        "tenant_id": record.tenant_id,
        "role": record.role,
        "created_at": record.created_at,
        "created_by": record.created_by,
        "last_seen_at": record.last_seen_at,
        "last_used_at": record.last_used_at,
        "expires_at": record.expires_at,
        "refused": refused.map(super::keys::KeyRefusal::as_str),
    })
}

fn failed(error: &dyn std::fmt::Display) -> ApiError {
    ApiError::internal("ssh_keys_failed", error, SERVER_FAILED)
}

/// The caller's own keys or, for an admin who asks, those of their tenant: all,
/// if they have none.
async fn list(
    State(state): State<AppState>,
    Extension(logins): Extension<Arc<GatewayLogins>>,
    caller: AuthPrincipal,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let everybody = query.bool("all", false);
    query.check()?;
    if everybody && !state.authz.is_admin(&caller).await {
        return Err(ApiError::forbidden("admin role required"));
    }
    let keys = &logins.keys;
    let records = keys.list_for(&caller, everybody).await;
    let records = records.map_err(|error| failed(&error))?;
    let shown = records.iter().map(|record| shown(keys, record)).collect();
    Ok(json_response(StatusCode::OK, &Value::Array(shown)))
}

/// Registers a key: the caller's own or, if they are an admin, somebody else's.
async fn add(
    State(state): State<AppState>,
    Extension(logins): Extension<Arc<GatewayLogins>>,
    caller: AuthPrincipal,
    source: SourceIp,
    headers: HeaderMap,
    body: JsonBody,
) -> Result<Response, ApiError> {
    let payload = body.object(BodyShape::Dict)?;
    if !is_ordinary_sign_in(&caller) || headers.contains_key(API_KEY_HEADER) {
        return Err(ApiError::forbidden("sign in yourself to add an SSH key"));
    }
    let is_given = GIVEN_FIELDS.iter().any(|name| payload.contains_key(*name));
    if is_given && !state.authz.is_admin(&caller).await {
        return Err(ApiError::forbidden("admin role required"));
    }
    let is_known = |name: &String| {
        let name = &name.as_str();
        OWN_FIELDS.contains(name) || GIVEN_FIELDS.contains(name)
    };
    if !payload.keys().all(is_known) {
        return Err(ApiError::unprocessable(
            "only public_key, name, subject, role and expires_in_s are taken",
        ));
    }
    let (key, name) = (public_key(&payload)?, name(&payload)?);
    let keys = &logins.keys;
    let added = if is_given {
        keys.add_for(&caller, key, &name, owner(&payload)?).await
    } else {
        keys.add_own(&caller, key, &name).await
    };
    let record = added.map_err(|error| match error {
        AddError::Store(error) => failed(&error),
        refusal => ApiError::detail(StatusCode::CONFLICT, refusal.to_string()),
    })?;
    let more = json!({"role": record.role, "expires_at": record.expires_at});
    note(&state, "ssh_key.add", &caller, &source, &record, more).await;
    Ok(json_response(StatusCode::OK, &shown(keys, &record)))
}

/// Removes a key, and ends what was opened with it.
async fn remove(
    State(state): State<AppState>,
    Extension(logins): Extension<Arc<GatewayLogins>>,
    caller: AuthPrincipal,
    source: SourceIp,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let as_admin = state.authz.is_admin(&caller).await;
    if !as_admin && !is_ordinary_sign_in(&caller) {
        return Err(ApiError::forbidden("sign in yourself to remove an SSH key"));
    }
    let failed = |error: ControlPlaneError| failed(&error);
    let removed = logins.keys.remove(&fingerprint, &caller, as_admin).await;
    let Some(record) = removed.map_err(failed)? else {
        return Err(ApiError::not_found("unknown SSH key"));
    };
    note(
        &state,
        "ssh_key.remove",
        &caller,
        &source,
        &record,
        json!({}),
    )
    .await;
    let ended = logins.recheck(&state, Some(&fingerprint)).await;
    ended.map_err(failed)?;
    let answer = json!({"ok": true, "fingerprint": fingerprint});
    Ok(json_response(StatusCode::OK, &answer))
}

fn public_key(payload: &Map<String, Value>) -> Result<PublicKeyLine, ApiError> {
    let line = payload.get("public_key").and_then(Value::as_str);
    let line =
        line.ok_or_else(|| ApiError::unprocessable("public_key must be the line of a public key"))?;
    parse_public_key(line).map_err(|error| ApiError::unprocessable(error.to_string()))
}

fn name(payload: &Map<String, Value>) -> Result<String, ApiError> {
    let name = payload.get("name").and_then(Value::as_str);
    let name = name.and_then(clean_name).ok_or_else(|| {
        ApiError::unprocessable(format!(
            "name must be 1 to {MAX_KEY_NAME_CHARS} visible characters"
        ))
    })?;
    Ok(name.to_owned())
}

/// Whom an admin gives a key to, what it may do and for how long: all of it has
/// to be said.
fn owner(payload: &Map<String, Value>) -> Result<Given, ApiError> {
    let subject = payload.get("subject").and_then(Value::as_str);
    let may_be_a_person = |subject: &&str| {
        is_plain_text(subject, MAX_SUBJECT_CHARS) && *subject != ANONYMOUS && !is_no_person(subject)
    };
    let subject = subject
        .filter(may_be_a_person)
        .ok_or_else(|| ApiError::unprocessable("subject must name the person or the program"))?;
    let role = payload.get("role").and_then(Value::as_str);
    let role = role
        .and_then(|role| {
            [Role::Viewer, Role::Operator, Role::Admin]
                .into_iter()
                .find(|r| r.as_str() == role)
        })
        .ok_or_else(|| ApiError::unprocessable("role must be viewer, operator or admin"))?;
    let lifetime = payload.get("expires_in_s").and_then(lifetime);
    let expires_in_s = lifetime.ok_or_else(|| {
        ApiError::unprocessable(format!(
            "expires_in_s must be a whole number from {MIN_KEY_LIFETIME_S} to {MAX_KEY_LIFETIME_S}"
        ))
    })?;
    Ok(Given {
        subject_id: subject.to_owned(),
        role,
        expires_in_s,
    })
}

/// Not every language tells 60.0 from 60, so both are taken. Text is not.
fn lifetime(seconds: &Value) -> Option<u32> {
    let seconds = seconds.as_f64()?;
    let allowed = f64::from(MIN_KEY_LIFETIME_S)..=f64::from(MAX_KEY_LIFETIME_S);
    if seconds.fract() != 0.0 || !allowed.contains(&seconds) {
        return None;
    }
    // Whole, and within a year.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(seconds as u32)
}

async fn note(
    state: &AppState,
    action: &'static str,
    caller: &Principal,
    source: &SourceIp,
    record: &SshKeyRecord,
    more: Value,
) {
    let mut detail = json!({
        "fingerprint": record.fingerprint,
        "subject": record.subject_id,
        "tenant_id": record.tenant_id,
        "name": record.name,
    });
    if let (Some(detail), Value::Object(more)) = (detail.as_object_mut(), more) {
        detail.extend(more);
    }
    Audit {
        action,
        principal: &caller.subject_id,
        tenant_id: caller.tenant_id.as_deref(),
        session_id: "",
        session_tenant_id: None,
        source,
        detail,
    }
    .record(state)
    .await;
}
