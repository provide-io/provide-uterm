// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/api/approvals` (Go `routes_approvals.go`, `approvals_flow.go`, Python
//! `routes/approvals.py`), and the sweep that expires requests.
//!
//! An approval is a control of two people: whoever submitted a command does
//! not decide about it, either way.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::hub::{ApprovalRequest, ApprovalStatus};
use crate::people::identity_in;
use crate::server::audit::{Audit, SourceIp};
use crate::server::core::is_for_admin;
use crate::server::pathvalidate::path_params;
use crate::server::{json_response, ApiError, AppState, AuthPrincipal, QueryParams, RouteGroup};

/// How often overdue requests are expired.
pub(super) const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

pub(super) fn routes(group: RouteGroup) -> RouteGroup {
    group
        .route("/api/approvals", get(list))
        .route("/api/approvals/{request_id}/approve", post(approve))
        .route("/api/approvals/{request_id}/reject", post(reject))
        .background(Arc::new(sweep))
}

/// Expires overdue requests, which releases the browsers that wait for them.
pub(super) fn sweep(state: AppState, mut stop: watch::Receiver<bool>) -> BoxFuture<'static, ()> {
    Box::pin(async move {
        loop {
            // The runtime's timer, not the hub's clock: a manual clock never
            // makes anybody wait.
            let stopping = tokio::time::timeout(SWEEP_INTERVAL, stop.wait_for(|stop| *stop));
            let stopped = stopping.await.is_ok();
            if stopped {
                return;
            }
            state.hub.cleanup_expired_approvals().await;
        }
    })
}

/// The request a path names. Any text will do: a wrong one is only not found.
struct RequestId(String);

impl<S: Send + Sync> FromRequestParts<S> for RequestId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let params = path_params(parts, state).await?;
        let id = params.iter().next().map(|(_, id)| id.to_owned());
        Ok(Self(id.unwrap_or_default()))
    }
}

/// These routes spell the refusal their own way.
async fn require_admin(state: &AppState, principal: &AuthPrincipal) -> Result<(), ApiError> {
    if state.authz.is_admin(principal).await {
        Ok(())
    } else {
        Err(ApiError::forbidden("Admin role required"))
    }
}

fn document(request: &ApprovalRequest) -> Value {
    json!({
        "id": request.id,
        "worker_id": request.worker_id,
        "group_id": request.group_id,
        "is_fanout": request.is_fanout,
        "submitter_id": request.submitter_id,
        "submitter_tenant_id": request.submitter_tenant_id,
        "command": request.command,
        "status": request.status.as_str(),
        "created_at": request.created_at,
        "expires_at": request.expires_at,
    })
}

async fn list(
    State(state): State<AppState>,
    principal: AuthPrincipal,
) -> Result<Response, ApiError> {
    require_admin(&state, &principal).await?;
    let mut shown = Vec::new();
    for request in state.hub.approvals().pending_approvals() {
        if is_for_admin(&state.authz, &*state.registry, &principal, &request).await {
            shown.push(document(&request));
        }
    }
    Ok(json_response(StatusCode::OK, &shown.into()))
}

async fn approve(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    RequestId(id): RequestId,
) -> Result<Response, ApiError> {
    decide(&state, &principal, &source, &id, true, None).await
}

async fn reject(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    source: SourceIp,
    RequestId(id): RequestId,
    query: QueryParams,
) -> Result<Response, ApiError> {
    decide(&state, &principal, &source, &id, false, query.raw("reason")).await
}

async fn decide(
    state: &AppState,
    principal: &AuthPrincipal,
    source: &SourceIp,
    id: &str,
    approve: bool,
    reason: Option<&str>,
) -> Result<Response, ApiError> {
    require_admin(state, principal).await?;
    let unknown = || ApiError::not_found("Approval request not found");
    let request = state.hub.approvals().get(id).ok_or_else(unknown)?;
    if !is_for_admin(&state.authz, &*state.registry, principal, &request).await {
        return Err(unknown());
    }
    // A name means somebody within a tenant alone.
    let submitter = identity_in(
        request.submitter_tenant_id.as_deref(),
        &request.submitter_id,
    );
    if submitter == principal.person() {
        let verb = if approve { "approve" } else { "reject" };
        return Err(ApiError::forbidden(format!(
            "Cannot {verb} your own command"
        )));
    }
    let (status, detail) = resolve(state, &request, approve, reason, &principal.subject_id)
        .await
        .ok_or_else(|| {
            ApiError::detail(StatusCode::BAD_REQUEST, "Approval request is not pending")
        })?;
    let outcome = status.as_str();
    let session_tenant = state.hub.session_tenant(&request.worker_id).await;
    Audit {
        action: "approval.resolve",
        principal: &principal.subject_id,
        tenant_id: principal.tenant_id.as_deref(),
        session_id: &request.worker_id,
        session_tenant_id: session_tenant.as_deref(),
        source,
        detail: json!({"request_id": id, "outcome": outcome}),
    }
    .record(state)
    .await;
    match status {
        ApprovalStatus::Approved => {
            let mut answer = Map::from_iter([("status".to_owned(), "approved".into())]);
            if let Some(detail) = detail {
                answer.insert("detail".to_owned(), detail.into());
            }
            Ok(json_response(StatusCode::OK, &answer.into()))
        }
        ApprovalStatus::Rejected => Ok(json_response(
            StatusCode::OK,
            &json!({"status": "rejected"}),
        )),
        _ => Err(ApiError::detail(
            StatusCode::CONFLICT,
            format!(
                "Approval delivery refused: {}",
                detail.as_deref().unwrap_or("delivery_failed")
            ),
        )),
    }
}

/// Carries out a decision; `None` when there is nothing left to decide, which
/// an expired request leaves too.
async fn resolve(
    state: &AppState,
    request: &ApprovalRequest,
    approve: bool,
    reason: Option<&str>,
    resolver: &str,
) -> Option<(ApprovalStatus, Option<String>)> {
    if request.is_fanout {
        let fanout = &state.fanout;
        let resolved = fanout
            .resolve_approval(&request.id, approve, resolver)
            .await?;
        return Some((resolved.status, resolved.detail));
    }
    let hub = &state.hub;
    let resolved = hub
        .resolve_approval(&request.id, approve, reason, Some(resolver))
        .await?;
    Some((resolved.status, resolved.detail.map(str::to_owned)))
}
