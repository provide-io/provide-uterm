// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fan-out groups and sending to them. For admins of the whole server only.

use std::ops::Deref;
use std::sync::Arc;

use axum::extract::{FromRequest as _, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde_json::{json, Map, Value};

use crate::fanout::{FanOutGroup, MAX_COLLECT_MS};
use crate::server::audit::{Audit, SourceIp};
use crate::server::pathvalidate::path_params;
use crate::server::{is_valid_id, json_response, ApiError, AppState, AuthPrincipal, JsonBody};
use crate::serverauth::Principal;

/// Longest group name, in characters.
const MAX_NAME_CHARS: usize = 200;
/// Longest subject a group can be shared with, in characters.
const MAX_GRANTEE_CHARS: usize = 1024;
/// How much of a command the audit log keeps, in characters.
const AUDITED_COMMAND_CHARS: usize = 120;

/// The caller, who is an admin of the whole server. It is judged before the
/// path, the body or any group is looked at.
pub(super) struct GlobalAdmin(Arc<Principal>);

impl Deref for GlobalAdmin {
    type Target = Principal;

    fn deref(&self) -> &Principal {
        &self.0
    }
}

impl FromRequestParts<AppState> for GlobalAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let AuthPrincipal(principal) = AuthPrincipal::from_request_parts(parts, state).await?;
        if state.authz.is_admin(&principal).await {
            Ok(Self(principal))
        } else {
            Err(ApiError::forbidden("global admin role required"))
        }
    }
}

/// The path's group id. Whatever is not one names no group.
pub(super) struct GroupId(String);

impl FromRequestParts<AppState> for GroupId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        let id = params.iter().map(|(_, id)| id).next();
        let id = id.filter(|id| is_valid_id(id)).ok_or_else(no_group)?;
        Ok(Self(id.to_owned()))
    }
}

fn no_group() -> ApiError {
    ApiError::error(StatusCode::NOT_FOUND, "group not found")
}

fn unprocessable(message: impl Into<String>) -> ApiError {
    ApiError::error(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// The strings of a list of nothing else.
fn strings(value: &Value) -> Option<Vec<String>> {
    let texts = value.as_array()?.iter().map(Value::as_str);
    texts.map(|text| text.map(str::to_owned)).collect()
}

/// A request's JSON object, read field by field.
struct Fields(Map<String, Value>);

impl Fields {
    async fn read(request: Request) -> Result<Self, ApiError> {
        let body = JsonBody::from_request(request, &()).await;
        let unusable = || ApiError::unprocessable("request body must be a JSON object");
        let body = body.map_err(|error| match error.status() {
            StatusCode::UNPROCESSABLE_ENTITY => unusable(),
            _ => error,
        })?;
        match body.value() {
            Some(Value::Object(fields)) => Ok(Self(fields.clone())),
            _ => Err(unusable()),
        }
    }

    /// A field through `read`; `None` when it is absent or `null`.
    fn field<T>(
        &self,
        name: &str,
        kind: &str,
        read: impl FnOnce(&Value) -> Option<T>,
    ) -> Result<Option<T>, ApiError> {
        let value = self.0.get(name).filter(|value| !value.is_null());
        value
            .map(|value| read(value).ok_or_else(|| unprocessable(format!("{name} must be {kind}"))))
            .transpose()
    }

    fn text(&self, name: &str, max: usize) -> Result<Option<String>, ApiError> {
        let kind = format!("a string of at most {max} characters");
        self.field(name, &kind, |value| {
            let text = value.as_str()?;
            text.chars().nth(max).is_none().then(|| text.to_owned())
        })
    }

    /// A duration no longer than a member's answer may take.
    fn millis(&self, name: &str) -> Result<Option<i64>, ApiError> {
        let kind = format!("a whole number from 0 to {MAX_COLLECT_MS}");
        self.field(name, &kind, |value| {
            let value = value.as_i64()?;
            (0..=MAX_COLLECT_MS).contains(&value).then_some(value)
        })
    }

    fn group(&self, now: f64) -> Result<FanOutGroup, ApiError> {
        let ids = match self.0.get("worker_ids") {
            None => Vec::new(),
            Some(ids) => strings(ids)
                .ok_or_else(|| ApiError::unprocessable("worker_ids must be a list of strings"))?,
        };
        if !ids.iter().all(|id| is_valid_id(id)) {
            return Err(unprocessable("worker_ids must be a list of session ids"));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = self.text("name", MAX_NAME_CHARS)?.unwrap_or_default();
        let mut group = FanOutGroup::new(id, name, ids, now);
        let mode = self.field("mode", "parallel or sequential", |mode| {
            let mode = mode.as_str()?;
            matches!(mode, "parallel" | "sequential").then(|| mode.to_owned())
        })?;
        group.mode = mode.unwrap_or(group.mode);
        let stop = self.field("stop_on_first_error", "a boolean", Value::as_bool)?;
        group.stop_on_first_error = stop.unwrap_or(group.stop_on_first_error);
        group.error_pattern = self.field("error_pattern", "a string", |pattern| {
            pattern.as_str().map(str::to_owned)
        })?;
        group.quiesce_ms = self.millis("quiesce_ms")?.unwrap_or(group.quiesce_ms);
        let longest = self.millis("max_response_ms")?;
        group.max_response_ms = longest.unwrap_or(group.max_response_ms);
        let threshold = self.field("divergence_threshold", "a number from 0 to 1", |value| {
            value.as_f64().filter(|value| (0.0..=1.0).contains(value))
        })?;
        group.divergence_threshold = threshold.unwrap_or(group.divergence_threshold);
        Ok(group)
    }
}

/// Every member must exist, unless dormant ones are allowed, and be readable.
async fn judge_members(
    state: &AppState,
    principal: &Principal,
    group: &FanOutGroup,
) -> Result<(), ApiError> {
    for worker_id in &group.worker_ids {
        // Resolved once: asked twice, a session could be unreadable the first
        // time and merely unknown, so admitted, the second.
        let Some(session) = state.registry.definition(worker_id).await else {
            if state.fanout.allow_unknown_members() {
                continue;
            }
            return Err(ApiError::error(
                StatusCode::BAD_REQUEST,
                format!("unknown fan-out session: {worker_id}"),
            ));
        };
        if !state.authz.can_read_session(principal, &session).await {
            return Err(ApiError::error(
                StatusCode::FORBIDDEN,
                format!("forbidden: no read access to session {worker_id}"),
            ));
        }
    }
    Ok(())
}

async fn audit(
    state: &AppState,
    principal: &Principal,
    source: &SourceIp,
    action: &'static str,
    detail: Value,
) {
    Audit {
        action,
        principal: &principal.subject_id,
        session_id: "",
        source,
        detail,
    }
    .record(state)
    .await;
}

pub(super) async fn create(
    State(state): State<AppState>,
    principal: GlobalAdmin,
    source: SourceIp,
    request: Request,
) -> Result<Response, ApiError> {
    let group = Fields::read(request).await?.group(state.clock.wall())?;
    if !state.fanout.authorization_ready() {
        return Err(ApiError::error(
            StatusCode::FORBIDDEN,
            "fan-out authorization is unavailable",
        ));
    }
    judge_members(&state, &principal, &group).await?;
    let (name, count) = (group.name.clone(), group.worker_ids.len());
    let created = state.fanout.create_group(group, &principal.subject_id);
    let id =
        created.map_err(|error| ApiError::error(StatusCode::BAD_REQUEST, error.to_string()))?;
    let detail = json!({"group_id": id, "name": name});
    audit(&state, &principal, &source, "fanout.create_group", detail).await;
    let body = json!({"group_id": id, "name": name, "session_count": count});
    Ok(json_response(StatusCode::OK, &body))
}

pub(super) async fn list(State(state): State<AppState>, principal: GlobalAdmin) -> Response {
    let groups = state.fanout.list_groups(&principal.subject_id);
    let describe = |group: &FanOutGroup| {
        json!({
            "group_id": group.group_id,
            "name": group.name,
            "session_count": group.worker_ids.len(),
            "mode": group.mode,
        })
    };
    let groups: Vec<Value> = groups.iter().map(describe).collect();
    json_response(StatusCode::OK, &groups.into())
}

/// A group the caller made or was granted.
fn visible(state: &AppState, principal: &Principal, id: &str) -> Result<FanOutGroup, ApiError> {
    let group = state.fanout.get_group(id, &principal.subject_id);
    group.ok_or_else(no_group)
}

/// Refuses whoever did not make the group.
fn own(
    state: &AppState,
    principal: &Principal,
    id: &str,
    refusal: &'static str,
) -> Result<(), ApiError> {
    if visible(state, principal, id)?.created_by == principal.subject_id {
        Ok(())
    } else {
        Err(ApiError::error(StatusCode::FORBIDDEN, refusal))
    }
}

pub(super) async fn delete(
    State(state): State<AppState>,
    principal: GlobalAdmin,
    GroupId(id): GroupId,
    source: SourceIp,
) -> Result<Response, ApiError> {
    let refusal = "only the group creator can delete it";
    own(&state, &principal, &id, refusal)?;
    state.fanout.delete_group(&id, &principal.subject_id);
    let detail = json!({"group_id": id});
    audit(&state, &principal, &source, "fanout.delete_group", detail).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(super) async fn send(
    State(state): State<AppState>,
    principal: GlobalAdmin,
    GroupId(id): GroupId,
    source: SourceIp,
    request: Request,
) -> Result<Response, ApiError> {
    visible(&state, &principal, &id)?;
    let fields = Fields::read(request).await?;
    let command = match fields.0.get("data") {
        None => String::new(),
        Some(Value::String(data)) => data.clone(),
        Some(_) => return Err(ApiError::unprocessable("data must be a string")),
    };
    let quiesce_ms = fields.millis("quiesce_ms")?;
    let max_response_ms = fields.millis("max_response_ms")?;
    let sending = state
        .fanout
        .send(&id, &command, &principal, quiesce_ms, max_response_ms);
    let result = tokio::select! {
        result = sending => Some(result),
        () = state.stopping() => None,
    };
    let audited: String = command.chars().take(AUDITED_COMMAND_CHARS).collect();
    let send_id = result.as_ref().map(|result| result.send_id.as_str());
    let detail = json!({"group_id": id, "send_id": send_id, "command": audited});
    audit(&state, &principal, &source, "fanout.send", detail).await;
    let result = result.ok_or_else(|| {
        ApiError::error(StatusCode::SERVICE_UNAVAILABLE, "server is shutting down")
    })?;
    Ok(json_response(
        StatusCode::OK,
        &Value::Object(result.to_payload()),
    ))
}

pub(super) async fn grant(
    State(state): State<AppState>,
    principal: GlobalAdmin,
    GroupId(id): GroupId,
    source: SourceIp,
    request: Request,
) -> Result<Response, ApiError> {
    let refusal = "only the group creator can grant access";
    own(&state, &principal, &id, refusal)?;
    let fields = Fields::read(request).await?;
    let grantee = fields.text("grantee", MAX_GRANTEE_CHARS)?;
    let grantee = grantee.unwrap_or_default();
    let creator = &principal.subject_id;
    if !state.fanout.grant_access(&id, &grantee, creator) {
        return Err(ApiError::error(
            StatusCode::CONFLICT,
            "group is shared with too many others",
        ));
    }
    let detail = json!({"group_id": id, "grantee": grantee});
    audit(&state, &principal, &source, "fanout.grant_access", detail).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}
