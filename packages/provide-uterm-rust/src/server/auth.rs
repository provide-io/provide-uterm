// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who is calling: the checks [`RouteGroup`](super::RouteGroup) puts in front
//! of every route, and the extractors that read their result.

use std::net::SocketAddr;
use std::ops::Deref;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::UPGRADE;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use serde_json::{json, Map, Value};
use subtle::ConstantTimeEq as _;

use super::error::ApiError;
use super::pathvalidate::{invalid_worker_params, path_params};
use super::routes_tunnels::{resolve_share_principal, resolve_tunnel_worker};
use super::state::AppState;
use super::testmode;
use crate::hub;
use crate::serverauth::{
    extract_bearer_token, AuthRequest, Capability, Principal, Role, ANONYMOUS,
};

/// The address of the client's end of the connection, set by
/// [`Server::serve`](super::Server::serve).
#[derive(Debug, Clone, Copy)]
pub(super) struct Peer(pub(super) SocketAddr);

/// The authenticated caller. Any handler on an authenticated route may take
/// it; on a [`public`](super::RouteGroup::public) one it refuses with a 401.
#[derive(Debug, Clone)]
pub struct AuthPrincipal(pub Arc<Principal>);

impl Deref for AuthPrincipal {
    type Target = Principal;

    fn deref(&self) -> &Principal {
        &self.0
    }
}

impl AuthPrincipal {
    /// Whether the caller holds one of `roles`.
    #[must_use]
    pub fn has_any_role(&self, roles: &[Role]) -> bool {
        roles.iter().any(|role| self.roles.contains(role))
    }

    /// Refuses a caller who holds none of `roles`.
    ///
    /// # Errors
    ///
    /// 403 `insufficient role privileges`.
    pub fn require_any_role(&self, roles: &[Role]) -> Result<(), ApiError> {
        if self.has_any_role(roles) {
            Ok(())
        } else {
            Err(ApiError::forbidden("insufficient role privileges"))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AuthPrincipal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let principal = parts.extensions.get::<Self>().cloned();
        principal.ok_or_else(ApiError::unauthenticated)
    }
}

/// The caller, who is an admin of the whole server; anyone else gets a 403
/// `admin role required`.
#[derive(Debug, Clone)]
pub struct AdminPrincipal(pub Arc<Principal>);

impl Deref for AdminPrincipal {
    type Target = Principal;

    fn deref(&self) -> &Principal {
        &self.0
    }
}

impl FromRequestParts<AppState> for AdminPrincipal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let AuthPrincipal(principal) = AuthPrincipal::from_request_parts(parts, state).await?;
        if state.authz.is_admin(&principal).await {
            Ok(Self(principal))
        } else {
            Err(ApiError::forbidden("admin role required"))
        }
    }
}

/// What a `/worker/{worker_id}/…` route does to the session, which decides who
/// may call it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerAccess {
    /// Drives it: `session.control.hijack`.
    Hijack,
    /// Changes who may type: `session.control.mode`.
    Mode,
    /// Only looks: `session.read`.
    Read,
    /// Administers the worker: an admin of the whole server.
    Admin,
}

/// A caller as the hub knows them.
pub(super) fn hub_principal(principal: &Principal) -> hub::Principal {
    hub::Principal {
        subject_id: principal.subject_id.clone(),
        roles: principal
            .roles
            .iter()
            .map(|role| role.as_str().to_owned())
            .collect(),
        claims: principal.claims.clone(),
    }
}

/// Whether a request asks for a WebSocket.
pub(super) fn is_websocket(headers: &HeaderMap) -> bool {
    let upgrade = headers.get(UPGRADE);
    upgrade.is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

fn auth_request(request: &Request) -> AuthRequest {
    let peer = request.extensions().get::<Peer>();
    AuthRequest::from_headers(request.headers(), peer.map(|Peer(address)| address.ip()))
}

/// The request's path, decoded. One that is not UTF-8 matches no route that
/// looks at it here.
fn decoded_path(request: &Request) -> String {
    let path = percent_decode_str(request.uri().path());
    path.decode_utf8().unwrap_or_default().into_owned()
}

/// The configured identity provider's answer. A failure is nobody.
async fn configured(state: &AppState, request: &AuthRequest) -> Option<Principal> {
    let answer = state.identity.authenticate(request).await;
    let principal = answer.unwrap_or_else(|error| {
        super::log_error(&format!("identity_provider_failed error={error}"));
        None
    });
    principal.filter(|principal| principal.subject_id != ANONYMOUS)
}

/// The worker whose shared bearer token this is.
fn worker(state: &AppState, path: &str, request: &AuthRequest) -> Option<Principal> {
    let expected = state.config.auth.worker_bearer_token.as_ref()?.expose();
    if expected.is_empty() || !path.starts_with("/ws/worker/") {
        return None;
    }
    let token = extract_bearer_token(request)?;
    if !bool::from(token.as_bytes().ct_eq(expected.as_bytes())) {
        return None;
    }
    let mut principal = Principal::new("worker", [Role::Admin]);
    principal.scopes.insert("*".to_owned());
    Some(principal)
}

/// Lets only an authenticated caller through, whom it attaches.
pub(super) async fn require_http(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let credentials = auth_request(&request);
    let share = resolve_share_principal(&state, &decoded_path(&request), &credentials);
    let principal = match share {
        Some((principal, link)) => {
            request.extensions_mut().insert(link);
            Some(principal)
        }
        None => configured(&state, &credentials).await,
    };
    let Some(principal) = principal else {
        state.metrics.inc("auth_failures_http_total", 1);
        super::log_info("authn_denied surface=http");
        return ApiError::unauthenticated().into_response();
    };
    let principal = AuthPrincipal(Arc::new(principal));
    request.extensions_mut().insert(principal);
    next.run(request).await
}

/// The same for a WebSocket route: test mode, a share cookie, a tunnel token,
/// the worker token and the identity provider, in that order. A request that
/// is no handshake gets the 404 of a path that does not exist.
pub(super) async fn require_websocket(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    if !is_websocket(request.headers()) {
        return ApiError::not_found("Not Found").into_response();
    }
    let credentials = auth_request(&request);
    let path = decoded_path(&request);
    let known = if state.test_mode {
        Some(testmode::principal())
    } else {
        resolve_share_principal(&state, &path, &credentials)
            .map(|(principal, _)| principal)
            .or_else(|| resolve_tunnel_worker(&state, &path, &credentials))
            .or_else(|| worker(&state, &path, &credentials))
    };
    let principal = match known {
        Some(principal) => Some(principal),
        None => configured(&state, &credentials).await,
    };
    let Some(principal) = principal else {
        state.metrics.inc("auth_failures_ws_total", 1);
        super::log_info("authn_denied surface=websocket");
        return ApiError::unauthenticated_websocket().into_response();
    };
    let principal = AuthPrincipal(Arc::new(principal));
    request.extensions_mut().insert(principal);
    next.run(request).await
}

/// Lets only a caller with `access` to the worker's session through. Runs
/// after [`require_http`], on the decoded path parameters.
pub(super) async fn require_worker_access(
    State((state, access)): State<(AppState, WorkerAccess)>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    match worker_access(&state, access, &mut parts).await {
        Ok(()) => next.run(Request::from_parts(parts, body)).await,
        Err(refusal) => refusal.into_response(),
    }
}

async fn worker_access(
    state: &AppState,
    access: WorkerAccess,
    parts: &mut Parts,
) -> Result<(), ApiError> {
    let principal = AuthPrincipal::from_request_parts(parts, state).await?;
    let params = path_params(parts, state).await?;
    let worker_id = params
        .iter()
        .find_map(|(name, value)| (name == "worker_id").then_some(value));
    let invalid = invalid_worker_params(&params);
    if !invalid.is_empty() {
        return Err(ApiError::invalid(&invalid));
    }
    // A route without a worker has no session to judge it by: admins only.
    let worker_id = worker_id.unwrap_or_default();
    let (denied, reason) = match access {
        WorkerAccess::Admin => {
            if state.authz.is_admin(&principal).await {
                return Ok(());
            }
            let denied = ApiError::forbidden("admin role required");
            (denied, "admin_required")
        }
        WorkerAccess::Read => match state.readable_session(&principal, worker_id).await {
            Ok(_) => return Ok(()),
            Err(denied) => (denied, "read_denied"),
        },
        WorkerAccess::Hijack | WorkerAccess::Mode => {
            let capability = if access == WorkerAccess::Mode {
                Capability::SessionMode
            } else {
                Capability::SessionHijack
            };
            let session = state.mutable_session(&principal, worker_id, capability);
            match session.await {
                Ok(_) => return Ok(()),
                Err(denied) => (denied, "mutate_denied"),
            }
        }
    };
    let reason = if denied.status() == StatusCode::NOT_FOUND {
        "unknown_session"
    } else {
        reason
    };
    let metadata = json!({"status": denied.status().as_u16(), "reason": reason});
    let metadata: Map<String, Value> = metadata.as_object().cloned().unwrap_or_default();
    let subject = Some(principal.subject_id.as_str());
    let hub = &state.hub;
    hub.emit_telemetry("auth.denied", worker_id, subject, None, metadata)
        .await;
    Err(denied)
}
