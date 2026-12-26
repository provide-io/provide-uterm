// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who a tunnel's tokens make the caller, and the invite link that hands a
//! share cookie out.

use std::fmt::Display;

use axum::extract::{FromRequestParts, State};
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};

use super::super::auth::Peer;
use super::super::error::ApiError;
use super::super::pathvalidate::{is_valid_id, SessionId};
use super::super::query::QueryParams;
use super::super::state::AppState;
use super::super::{log_info, SERVER_FAILED};
use crate::serverauth::{extract_bearer_token, AuthRequest, Principal, Role};
use crate::serverconfig::mount_prefix;
use crate::tunnel::{invite_matches_token_hash, verify_token, Role as ShareRole, TokenRecord};

/// The credentials of the current request, for the handlers that look at them
/// once more.
pub(super) struct Credentials(pub(super) AuthRequest);

impl Credentials {
    /// Where the request came from, as the audit trail and an address-bound
    /// token write it.
    pub(super) fn source_ip(&self) -> String {
        source_ip(&self.0)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Credentials {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let peer = parts.extensions.get::<Peer>();
        let peer = peer.map(|Peer(address)| address.ip());
        Ok(Self(AuthRequest::from_headers(&parts.headers, peer)))
    }
}

fn source_ip(request: &AuthRequest) -> String {
    let ip = request.source_ip();
    ip.map_or_else(|| "unknown".to_owned(), |ip| ip.to_string())
}

/// The name of the cookie that opens a shared session.
fn cookie_name(session_id: &str) -> String {
    format!("uterm_tunnel_{session_id}")
}

/// The session whose share cookie opens `path`, if one does, on a server whose
/// pages are under `app_path`.
pub(super) fn shared_session<'a>(app_path: &str, path: &'a str) -> Option<&'a str> {
    let page = path.strip_prefix(mount_prefix(app_path)).and_then(|page| {
        let (kind, id) = page.strip_prefix('/')?.split_once('/')?;
        matches!(kind, "session" | "operator" | "replay" | "inspect").then_some(id)
    });
    let under = |prefix: &str| {
        let rest = path.strip_prefix(prefix)?;
        Some(rest.split_once('/').unwrap_or((rest, "")))
    };
    let id = page
        .or_else(|| under("/api/sessions/").map(|(id, _)| id))
        .or_else(|| {
            let id = path.strip_prefix("/ws/browser/")?;
            id.strip_suffix("/term")
        })
        .or_else(|| {
            let (id, rest) = under("/worker/")?;
            (rest == "hijack" || rest.starts_with("hijack/")).then_some(id)
        })?;
    is_valid_id(id).then_some(id)
}

/// The tunnel's tokens, unless they have expired or belong to another address.
fn live_record(state: &AppState, id: &str, request: &AuthRequest) -> Option<TokenRecord> {
    let record = state.tunnels.get_token(id)?;
    // `partial_cmp` rather than `>`: a time that is no number has passed.
    let now = state.clock.wall();
    let live = now
        .partial_cmp(&record.expires_at)
        .is_some_and(std::cmp::Ordering::is_le);
    if !live {
        log_info(&format!("tunnel_token_expired session_id={id}"));
        return None;
    }
    let bound = state.config.tunnel.ip_binding;
    let issued = record.issued_ip.as_deref().filter(|ip| !ip.is_empty());
    if bound && issued.is_some_and(|ip| ip != source_ip(request)) {
        log_info(&format!("tunnel_token_ip_mismatch session_id={id}"));
        return None;
    }
    Some(record)
}

/// The link a request came by. The pages say so to their scripts and keep its
/// cookie alive; [`resolve_share_principal`] alone makes one, so that nobody
/// becomes a link's holder by the name in a token.
#[derive(Clone)]
pub(in crate::server) struct ShareLink {
    pub(in crate::server) role: &'static str,
    /// What the cookie held.
    pub(in crate::server) token: String,
}

/// The principal of the tunnel link in a share cookie, on the paths a share
/// opens: what it is good for at the terminal, beside whoever its holder is.
/// Asked for every authenticated route and WebSocket; `path` is decoded.
///
/// The cookie is the only way in: a token in a URL would end up in logs.
/// Whoever holds the control token drives the terminal of that one session,
/// whoever holds the share token may read it.
pub(in crate::server) fn resolve_share_principal(
    state: &AppState,
    path: &str,
    request: &AuthRequest,
) -> Option<(Principal, ShareLink)> {
    let id = shared_session(&state.config.ui.app_path, path)?;
    let presented = request.cookie(&cookie_name(id))?;
    let record = live_record(state, id, request)?;
    let subject = |role: &str| format!("share:{id}:{role}");
    let (mut principal, role, scope) = if verify_token(presented, &record.control_token_hash) {
        let mut principal = Principal::new(subject("operator"), [Role::Admin]);
        principal.admin_session_scope = Some(id.to_owned());
        (principal, "operator", "*")
    } else if verify_token(presented, &record.share_token_hash) {
        let mut principal = Principal::new(subject("viewer"), [Role::Viewer]);
        principal.tunnel_share = true;
        (principal, "viewer", "session.read")
    } else {
        log_info(&format!("tunnel_token_validation_failed session_id={id}"));
        return None;
    };
    principal.scopes.insert(scope.to_owned());
    let token = presented.to_owned();
    Some((principal, ShareLink { role, token }))
}

/// As whom a request may serve a tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::server) enum Agent {
    /// The tunnel's own, with the token it has.
    Own(String),
    /// Any worker of the hub.
    Worker,
}

/// Whether the request may serve the tunnel `id`: with the hub's worker token
/// or the tunnel's own, or as any worker of a hub without a token where the
/// tunnel has none either.
pub(in crate::server) fn agent_of(
    state: &AppState,
    id: &str,
    request: &AuthRequest,
) -> Option<Agent> {
    let presented = extract_bearer_token(request).unwrap_or_default();
    // One that has expired still is a tunnel with a token.
    if state.tunnels.get_token(id).is_none() {
        return state.hub.admits_worker(presented).then_some(Agent::Worker);
    }
    if state.hub.is_worker_token(presented) {
        return Some(Agent::Worker);
    }
    let record = live_record(state, id, request)?;
    // To the second when no other one is let in with it.
    let is_own = state.clock.wall() < record.expires_at
        && verify_token(presented, &record.worker_token_hash);
    is_own.then(|| Agent::Own(presented.to_owned()))
}

/// Who a tunnel's worker token makes the caller, on `/tunnel/{worker_id}`, and
/// that token if it is the tunnel's own. Asked for WebSocket connections only.
pub(in crate::server) fn resolve_tunnel_worker(
    state: &AppState,
    path: &str,
    request: &AuthRequest,
) -> Option<(Principal, Option<String>)> {
    let id = path.strip_prefix("/tunnel/").filter(|id| is_valid_id(id))?;
    let own_token = match agent_of(state, id, request)? {
        Agent::Own(token) => Some(token),
        Agent::Worker => None,
    };
    let mut principal = Principal::new("worker", [Role::Admin]);
    principal.scopes.insert("*".to_owned());
    Some((principal, own_token))
}

/// `GET /s/{session_id}?invite=…`: trades a one-time invite for the share
/// cookie and goes on to the session's page. Without an invite it only goes on.
pub(super) async fn short_link(
    State(state): State<AppState>,
    id: Result<SessionId, ApiError>,
    query: QueryParams,
) -> Result<Response, ApiError> {
    let malformed = |_| ApiError::unprocessable("invalid route path parameters");
    let SessionId(id) = id.map_err(malformed)?;
    let record = state.tunnels.get_token(&id).unwrap_or_default();
    let mut page = match record.share_page.as_str() {
        "inspect" => "inspect",
        _ => "session",
    };
    let mut cookie = None;
    if let Some(sent) = query.raw("invite").filter(|invite| !invite.is_empty()) {
        let now = state.clock.wall();
        let invite = state.tunnels.consume_invite(sent, &id, now);
        let invite = invite.ok_or_else(|| ApiError::forbidden("invalid or expired invite"))?;
        let hash = if invite.role == ShareRole::Operator {
            page = "operator";
            &record.control_token_hash
        } else {
            &record.share_token_hash
        };
        if !invite_matches_token_hash(&invite, hash) {
            return Err(ApiError::forbidden("stale invite"));
        }
        // Only the configuration decides on `Secure`, never a header.
        let tunnel = &state.config.tunnel;
        let secure = if tunnel.cookie_secure { "; Secure" } else { "" };
        cookie = Some(format!(
            "{}={}; HttpOnly; Path=/; SameSite={}{secure}",
            cookie_name(&id),
            invite.tunnel_token,
            tunnel.cookie_samesite.as_str(),
        ));
    }
    let app = mount_prefix(&state.config.ui.app_path);
    let id = percent_encoding::utf8_percent_encode(&id, percent_encoding::NON_ALPHANUMERIC);
    // `-` and `_` need no escape in a path, and the reference leaves them.
    let id = id.to_string().replace("%2D", "-").replace("%5F", "_");
    let mut response = StatusCode::FOUND.into_response();
    let headers = response.headers_mut();
    headers.insert(LOCATION, header(&format!("{app}/{page}/{id}"))?);
    if let Some(cookie) = cookie {
        let mut value = header(&cookie)?;
        value.set_sensitive(true);
        headers.insert(SET_COOKIE, value);
    }
    Ok(response)
}

fn header(value: &str) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(value).map_err(|error| {
        ApiError::internal("share_redirect", &error as &dyn Display, SERVER_FAILED)
    })
}
