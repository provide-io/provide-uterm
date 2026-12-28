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

use super::error::ApiError;
use super::gateways::{GatewayLogins, Knock, ThroughGateway};
use super::pathvalidate::{invalid_worker_params, path_params};
use super::routes_tunnels::{resolve_share_principal, resolve_tunnel_worker};
use super::state::AppState;
use super::testmode;
use super::visits::{door_of, guard, Open};
use crate::serverauth::{
    extract_bearer_token, AuthRequest, Capability, Principal, Role, ANONYMOUS, API_KEY_HEADER,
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

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl std::future::Future<Output = Result<Self, ApiError>> {
        let principal = parts.extensions.get::<Self>().cloned();
        std::future::ready(principal.ok_or_else(ApiError::unauthenticated))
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

/// The gateways, and the pass of one that the request carries. Whoever brings a
/// pass is judged by it alone, before and instead of any other way in.
fn knocks(state: &AppState, request: &Request) -> Option<(Arc<GatewayLogins>, Knock)> {
    let gateways = state.gateways.as_ref()?;
    let knock = Knock::of(request, &decoded_path(request))?;
    Some((Arc::clone(gateways), knock))
}

/// The configured identity provider's answer. A failure is nobody. The SSH keys
/// of whoever signs in follow them.
async fn configured(state: &AppState, request: &AuthRequest) -> Option<Principal> {
    let answer = state.identity.authenticate(request).await;
    let principal = answer.unwrap_or_else(|_| {
        super::log_error("identity_provider_failed");
        None
    });
    let principal = principal.filter(|principal| principal.subject_id != ANONYMOUS)?;
    // An API key is no sign-in, whatever name an identity provider gives its
    // holder.
    let gateways = state.gateways.as_ref();
    if let Some(gateways) = gateways.filter(|_| request.header(API_KEY_HEADER).is_none()) {
        gateways.follow_sign_in(&principal).await;
    }
    Some(principal)
}

/// The worker the hub admits with this request's bearer token.
fn worker_of(state: &AppState, path: &str, request: &AuthRequest) -> Option<Principal> {
    let token = extract_bearer_token(request).unwrap_or_default();
    if !path.starts_with("/ws/worker/") || !state.hub.admits_worker(token) {
        return None;
    }
    let mut principal = Principal::new("worker", [Role::Admin]);
    principal.scopes.insert("*".to_owned());
    Some(principal)
}

/// Notes a request at a door behind which something stays open. This comes
/// before anybody is asked who it is, so that nothing changes unnoticed.
fn opened(state: &AppState, request: &Request, path: &str) -> Option<Arc<Open>> {
    let is_websocket = is_websocket(request.headers());
    let (session_id, door) = door_of(is_websocket, request.method(), path)?;
    Some(Arc::new(state.visits.open(session_id, door)))
}

/// Lets only an authenticated caller through, whom it attaches.
pub(super) async fn require_http(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = decoded_path(&request);
    let open = opened(&state, &request, &path);
    if let Some((gateways, knock)) = knocks(&state, &request) {
        let login = match gateways.admit(&state, knock).await {
            Ok(login) => login,
            Err(refusal) => {
                if refusal.status().is_client_error() {
                    state.metrics.inc("auth_failures_http_total", 1);
                }
                return refusal.into_response();
            }
        };
        if let Some(login) = &login {
            let principal = AuthPrincipal(Arc::new(login.principal()));
            request.extensions_mut().insert(principal);
        }
        request.extensions_mut().insert(ThroughGateway(login));
        return next.run(request).await;
    }
    let credentials = auth_request(&request);
    let share = resolve_share_principal(&state, &path, &credentials);
    let mut principal = configured(&state, &credentials).await;
    let mut link_token = None;
    if let Some((held, link)) = share {
        link_token = Some(link.token.clone());
        request.extensions_mut().insert(link);
        principal = Some(Principal::with_link(principal, held));
    }
    let Some(principal) = principal else {
        state.metrics.inc("auth_failures_http_total", 1);
        super::log_info("authn_denied surface=http");
        return ApiError::unauthenticated().into_response();
    };
    let principal = Arc::new(principal);
    let attached = AuthPrincipal(Arc::clone(&principal));
    request.extensions_mut().insert(attached);
    let Some(open) = open else {
        return next.run(request).await;
    };
    open.note(|who| {
        who.principal = Some(principal);
        who.link_token = link_token;
    });
    request.extensions_mut().insert(Arc::clone(&open));
    guard(open, next.run(request)).await
}

/// The same for a WebSocket route: test mode, a share cookie beside the
/// identity provider, a tunnel token, the worker token and the identity provider
/// alone, in that order. A request that is no handshake gets the 404 of a path
/// that does not exist.
pub(super) async fn require_websocket(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    if !is_websocket(request.headers()) {
        return ApiError::not_found("Not Found").into_response();
    }
    let path = decoded_path(&request);
    let open = opened(&state, &request, &path);
    if let Some((gateways, knock)) = knocks(&state, &request) {
        // At this door a key that opens nothing is an error, never nobody.
        let login = gateways.admit(&state, knock).await;
        let login = login.and_then(|login| login.ok_or_else(ApiError::unauthenticated));
        let login = match login {
            Ok(login) => login,
            Err(refusal) => {
                if refusal.status().is_client_error() {
                    state.metrics.inc("auth_failures_ws_total", 1);
                }
                if refusal.status() == StatusCode::UNAUTHORIZED {
                    return ApiError::unauthenticated_websocket().into_response();
                }
                return refusal.into_response();
            }
        };
        let principal = Arc::new(login.principal());
        if let Some(open) = open {
            open.note(|who| who.principal = Some(Arc::clone(&principal)));
            request.extensions_mut().insert(open);
        }
        let watched = Arc::new(gateways.opened(login));
        let extensions = request.extensions_mut();
        extensions.insert(AuthPrincipal(principal));
        extensions.insert(watched);
        return next.run(request).await;
    }
    let credentials = auth_request(&request);
    let mut link_token = None;
    let mut agent_token = None;
    let principal = if state.test_mode {
        Some(testmode::principal())
    } else if let Some((held, link)) = resolve_share_principal(&state, &path, &credentials) {
        link_token = Some(link.token);
        let own = configured(&state, &credentials).await;
        Some(Principal::with_link(own, held))
    } else {
        let agent = resolve_tunnel_worker(&state, &path, &credentials);
        let worker = agent.map(|(agent, own_token)| {
            agent_token = own_token;
            agent
        });
        match worker.or_else(|| worker_of(&state, &path, &credentials)) {
            Some(worker) => Some(worker),
            None => configured(&state, &credentials).await,
        }
    };
    let Some(principal) = principal else {
        state.metrics.inc("auth_failures_ws_total", 1);
        super::log_info("authn_denied surface=websocket");
        return ApiError::unauthenticated_websocket().into_response();
    };
    let principal = Arc::new(principal);
    // Test mode has nobody who could lose a right.
    if let Some(open) = open.filter(|_| !state.test_mode) {
        open.note(|who| {
            who.principal = Some(Arc::clone(&principal));
            who.link_token = link_token;
            who.agent_token = agent_token;
        });
        request.extensions_mut().insert(open);
    }
    request.extensions_mut().insert(AuthPrincipal(principal));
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
            let refused = || ApiError::forbidden("admin role required");
            if !state.authz.is_admin(&principal).await {
                (refused(), "admin_required")
            } else if principal.tenant_id.is_none() {
                // The hub knows workers that no session describes, and says
                // which it does not.
                return Ok(());
            } else {
                match state.known_session(&principal, worker_id).await {
                    Ok(session) if state.authz.belongs(&principal, &session).await => {
                        return Ok(());
                    }
                    Ok(_) => (refused(), "admin_required"),
                    Err(unknown) => (unknown, "unknown_session"),
                }
            }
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
            let session = state.drivable_session(&principal, worker_id, capability);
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
