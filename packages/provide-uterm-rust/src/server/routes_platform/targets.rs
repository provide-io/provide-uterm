// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/api/graphical-targets`: which consoles there are. The tenant always comes
//! from the authenticated caller.

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Value};

use super::target_body::GraphicalTargetBody;
use crate::graphical::{
    Definition, ErrorCode, GraphicalError, Registry, Scope, ERR_ALREADY_EXISTS, ERR_BACKEND,
    ERR_CONFLICT, ERR_IMMUTABLE, ERR_INVALID_PAYLOAD, ERR_NOT_FOUND, ERR_TARGET_ID_MISMATCH,
    ERR_TENANT_MANAGED, ERR_UNAVAILABLE,
};
use crate::pycompat::{loads, strip};
use crate::server::error::{json_response, ApiError, SERVER_FAILED};
use crate::server::pathvalidate::path_params;
use crate::server::{read_body, AppState, AuthPrincipal, QueryParams, MAX_BODY_BYTES};
use crate::serverauth::{Capability, Principal};

/// Most targets on a page.
const MAX_PAGE: usize = 200;
/// Targets on a page unless asked otherwise.
const DEFAULT_PAGE: usize = 100;
/// Said to a caller without the capability or without a tenant.
pub(super) const DENIED: &str = "graphical target access denied";

fn refuse(status: StatusCode, code: &str, message: &str) -> ApiError {
    let body = json!({"detail": {"code": code, "message": message}});
    ApiError::with_body(status, body)
}

fn invalid(message: &str) -> ApiError {
    refuse(
        StatusCode::UNPROCESSABLE_ENTITY,
        ERR_INVALID_PAYLOAD,
        message,
    )
}

/// The same for a target that is another tenant's as for one that is not.
fn absent() -> ApiError {
    refuse(
        StatusCode::NOT_FOUND,
        ERR_NOT_FOUND,
        "graphical target not found",
    )
}

fn refusal(error: &GraphicalError) -> ApiError {
    let (status, code, message) = match error.code {
        ErrorCode::NotFound | ErrorCode::Forbidden => return absent(),
        ErrorCode::Invalid => return invalid("graphical target definition is invalid"),
        ErrorCode::AlreadyExists => (
            StatusCode::CONFLICT,
            ERR_ALREADY_EXISTS,
            "graphical target already exists",
        ),
        ErrorCode::Immutable => (
            StatusCode::CONFLICT,
            ERR_IMMUTABLE,
            "static graphical target is immutable",
        ),
        ErrorCode::Conflict => (
            StatusCode::CONFLICT,
            ERR_CONFLICT,
            "graphical target transaction conflicted",
        ),
        ErrorCode::Closed => (
            StatusCode::SERVICE_UNAVAILABLE,
            ERR_UNAVAILABLE,
            "graphical target service is unavailable",
        ),
        ErrorCode::Backend => (
            StatusCode::SERVICE_UNAVAILABLE,
            ERR_BACKEND,
            "graphical target backend failed",
        ),
    };
    refuse(status, code, message)
}

/// Runs a registry call where it may do file I/O.
pub(super) async fn registry<T: Send + 'static>(
    state: &AppState,
    call: impl FnOnce(&dyn Registry) -> Result<T, GraphicalError> + Send + 'static,
) -> Result<T, ApiError> {
    let registry = Arc::clone(&state.graphical);
    match tokio::task::spawn_blocking(move || call(&*registry)).await {
        Ok(result) => result.map_err(|error| refusal(&error)),
        Err(error) => Err(ApiError::internal(
            "graphical_registry",
            &error,
            SERVER_FAILED,
        )),
    }
}

/// The tenant whose targets the caller may see; `None` when it has none.
pub(super) fn scope_of(principal: &Principal) -> Option<Scope> {
    Scope::for_tenant(principal.tenant_id.as_deref()?)
}

/// A target as clients see it.
fn wire(target: &Definition) -> Value {
    Value::Object(target.public_copy().to_wire())
}

async fn authorize(
    state: &AppState,
    principal: &Principal,
    capability: Capability,
) -> Result<Scope, ApiError> {
    if !state.authz.has_capability(principal, capability).await {
        return Err(ApiError::forbidden(DENIED));
    }
    scope_of(principal).ok_or_else(|| ApiError::forbidden(DENIED))
}

/// The `{target_id}` of the path, which may be anything: a malformed one is
/// simply not there.
pub(super) struct TargetId(String);

impl<S: Send + Sync> FromRequestParts<S> for TargetId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        let first = params.iter().next();
        let id = first.map(|(_, id)| id.to_owned());
        id.map(Self).ok_or_else(absent)
    }
}

fn page_argument(
    query: &QueryParams,
    name: &str,
    default: usize,
    allowed: impl Fn(usize) -> bool,
    message: &str,
) -> Result<usize, ApiError> {
    let Some(sent) = query.raw(name).map(strip).filter(|sent| !sent.is_empty()) else {
        return Ok(default);
    };
    let value = sent.parse().ok().filter(|value| allowed(*value));
    value.ok_or_else(|| invalid(message))
}

/// `GET /api/graphical-targets`.
pub(super) async fn list(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    query: QueryParams,
) -> Result<Response, ApiError> {
    let scope = authorize(&state, &principal, Capability::TargetRead).await?;
    let limit = page_argument(
        &query,
        "limit",
        DEFAULT_PAGE,
        |limit| (1..=MAX_PAGE).contains(&limit),
        "limit must be between 1 and 200",
    )?;
    let offset = page_argument(&query, "offset", 0, |_| true, "offset must be non-negative")?;
    let targets = registry(&state, move |registry| registry.list(&scope)).await?;
    let page = targets.iter().skip(offset).take(limit);
    let items: Vec<Value> = page.map(wire).collect();
    let answer = json!({
        "items": items,
        "limit": limit,
        "offset": offset,
        "total": targets.len(),
    });
    Ok(json_response(StatusCode::OK, &answer))
}

async fn existing(state: &AppState, scope: &Scope, id: &str) -> Result<Definition, ApiError> {
    let (scope, id) = (scope.clone(), id.to_owned());
    let target = registry(state, move |registry| registry.get(&scope, &id)).await?;
    target.ok_or_else(absent)
}

/// `GET /api/graphical-targets/{target_id}`.
pub(super) async fn read(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    TargetId(id): TargetId,
) -> Result<Response, ApiError> {
    let scope = authorize(&state, &principal, Capability::TargetRead).await?;
    let target = existing(&state, &scope, &id).await?;
    Ok(json_response(StatusCode::OK, &wire(&target)))
}

async fn read_target(request: Request) -> Result<GraphicalTargetBody, ApiError> {
    // Whatever type the body claims to have, as in the reference.
    let body = read_body(request.into_body(), MAX_BODY_BYTES).await?;
    let body = std::str::from_utf8(&body).ok();
    let body = body.and_then(|body| loads(body).ok()).unwrap_or_default();
    let body = GraphicalTargetBody::read(&body).map_err(|message| invalid(&message))?;
    if body.names_tenant {
        return Err(refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            ERR_TENANT_MANAGED,
            "tenant_id is assigned from authenticated identity",
        ));
    }
    Ok(body)
}

/// `POST /api/graphical-targets`.
pub(super) async fn create(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    request: Request,
) -> Result<Response, ApiError> {
    let scope = authorize(&state, &principal, Capability::TargetManage).await?;
    let body = read_target(request).await?;
    if body.names_target {
        return Err(invalid(
            "target_id is server-assigned and cannot be supplied",
        ));
    }
    let mut target = body.definition;
    target.tenant_id = scope.tenant_id().unwrap_or_default().to_owned();
    target.target_id = super::random_id("gt-")
        .map_err(|error| ApiError::internal("random_id", &error, SERVER_FAILED))?;
    target.created_by = Some(principal.subject_id.clone());
    if strip(&target.display_name).is_empty() {
        "graphical-target".clone_into(&mut target.display_name);
    }
    let created = registry(&state, move |registry| registry.create(&scope, &target)).await?;
    let answer = wire(&created);
    Ok(json_response(StatusCode::CREATED, &answer))
}

/// `PUT /api/graphical-targets/{target_id}`.
pub(super) async fn update(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    TargetId(id): TargetId,
    request: Request,
) -> Result<Response, ApiError> {
    let scope = authorize(&state, &principal, Capability::TargetManage).await?;
    let body = read_target(request).await?;
    let target = &body.definition;
    if !target.target_id.is_empty() && target.target_id != id {
        return Err(refuse(
            StatusCode::CONFLICT,
            ERR_TARGET_ID_MISMATCH,
            "target_id must match the request path",
        ));
    }
    // Looked for in the caller's tenant first, so that a static target of
    // another one is not told apart from none.
    let current = existing(&state, &scope, &id).await?;
    let forgotten = body.forgotten(&current);
    if !forgotten.is_empty() {
        return Err(invalid(&format!(
            "{} is set and not in the update: send it again, or null to remove it",
            forgotten.join(", ")
        )));
    }
    let mut target = body.definition;
    target.target_id = id;
    target.tenant_id = current.tenant_id;
    target.is_system = current.is_system;
    target.updated_by = Some(principal.subject_id.clone());
    if strip(&target.display_name).is_empty() {
        target.display_name = current.display_name;
    }
    let updated = registry(&state, move |registry| registry.update(&scope, &target)).await?;
    Ok(json_response(StatusCode::OK, &wire(&updated)))
}

/// `DELETE /api/graphical-targets/{target_id}`.
pub(super) async fn remove(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    TargetId(id): TargetId,
) -> Result<StatusCode, ApiError> {
    let scope = authorize(&state, &principal, Capability::TargetManage).await?;
    // As for an update.
    existing(&state, &scope, &id).await?;
    registry(&state, move |registry| registry.delete(&scope, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}
