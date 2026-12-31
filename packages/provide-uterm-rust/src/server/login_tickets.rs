// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One-time loopback login tickets for browser authentication.
//!
//! Port of `provide.uterm.server.login_tickets`: a bounded, short-TTL,
//! single-use in-memory ticket store and loopback-only exchange endpoints
//! (`GET /app/?ticket=<t>` and `GET /auth/ticket?ticket=<t>`) that swap a
//! ticket for an `HttpOnly; SameSite=Strict; Path=/` auth cookie and redirect
//! `303 See Other` to `/app/` so the ticket never lingers in browser history.

use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use indexmap::IndexMap;
use serde_json::json;
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

use super::auth::Peer;
use super::error::{json_of, ApiError, SERVER_FAILED};
use super::routes::RouteGroup;
use super::state::AppState;
use crate::hub::{new_real_clock, SharedClock};
use crate::serverauth::{extract_bearer_token, AuthRequest, ANONYMOUS};
use crate::serverconfig::mount_prefix;

/// Default ticket lifetime, in seconds.
pub const DEFAULT_TICKET_TTL_S: f64 = 120.0;

/// Default maximum number of live tickets retained in memory.
pub const DEFAULT_MAX_TICKETS: usize = 256;

/// Number of cryptographically random bytes per ticket (`secrets.token_urlsafe(32)`).
const TICKET_RANDOM_BYTES: usize = 32;

/// Errors returned by [`LoginTicketStore`].
#[derive(Debug, thiserror::Error)]
pub enum LoginTicketError {
    /// Configured TTL was not a positive finite number.
    #[error("ttl_s must be positive")]
    InvalidTtl,
    /// Configured maximum entry count was zero.
    #[error("max_entries must be >= 1")]
    InvalidMaxEntries,
    /// Attempted to issue a ticket for an empty bearer token.
    #[error("token must be non-empty")]
    EmptyToken,
    /// Operating system RNG failed.
    #[error("cannot generate random login ticket: {0}")]
    Random(#[from] getrandom::Error),
}

#[derive(Debug, Clone)]
struct TicketEntry {
    token: String,
    expires_at: f64,
}

/// Thread-safe, bounded, single-use in-memory login ticket store.
pub struct LoginTicketStore {
    ttl_s: f64,
    max_entries: usize,
    clock: SharedClock,
    entries: Mutex<IndexMap<String, TicketEntry>>,
}

impl std::fmt::Debug for LoginTicketStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginTicketStore")
            .field("ttl_s", &self.ttl_s)
            .field("max_entries", &self.max_entries)
            .finish_non_exhaustive()
    }
}

impl Default for LoginTicketStore {
    fn default() -> Self {
        Self::with_clock(new_real_clock())
    }
}

impl LoginTicketStore {
    /// Creates a ticket store with default TTL ([`DEFAULT_TICKET_TTL_S`]) and
    /// capacity ([`DEFAULT_MAX_TICKETS`]) backed by `clock`.
    #[must_use]
    pub fn with_clock(clock: SharedClock) -> Self {
        Self {
            ttl_s: DEFAULT_TICKET_TTL_S,
            max_entries: DEFAULT_MAX_TICKETS,
            clock,
            entries: Mutex::new(IndexMap::new()),
        }
    }

    /// Creates a ticket store with custom `ttl_s`, `max_entries`, and `clock`.
    ///
    /// # Errors
    ///
    /// Returns [`LoginTicketError::InvalidTtl`] if `ttl_s` is not positive and
    /// finite, or [`LoginTicketError::InvalidMaxEntries`] if `max_entries < 1`.
    pub fn new(
        ttl_s: f64,
        max_entries: usize,
        clock: SharedClock,
    ) -> Result<Self, LoginTicketError> {
        if !ttl_s.is_finite() || ttl_s <= 0.0 {
            return Err(LoginTicketError::InvalidTtl);
        }
        if max_entries < 1 {
            return Err(LoginTicketError::InvalidMaxEntries);
        }
        Ok(Self {
            ttl_s,
            max_entries,
            clock,
            entries: Mutex::new(IndexMap::new()),
        })
    }

    /// Configured ticket TTL in seconds.
    #[must_use]
    pub fn ttl_s(&self) -> f64 {
        self.ttl_s
    }

    /// Number of currently unexpired tickets in the store.
    #[must_use]
    pub fn len(&self) -> usize {
        let now = self.clock.monotonic();
        let mut entries = self.lock();
        purge_expired(&mut entries, now);
        entries.len()
    }

    /// Whether there are no unexpired tickets in the store.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Issues a fresh single-use ticket bound to `token`.
    ///
    /// # Errors
    ///
    /// Returns [`LoginTicketError::EmptyToken`] if `token` is blank, or
    /// [`LoginTicketError::Random`] if the OS RNG fails.
    pub fn issue(&self, token: &str) -> Result<String, LoginTicketError> {
        let clean = token.trim();
        if clean.is_empty() {
            return Err(LoginTicketError::EmptyToken);
        }
        let ticket = generate_ticket()?;
        let now = self.clock.monotonic();
        let mut entries = self.lock();
        purge_expired(&mut entries, now);
        while entries.len() >= self.max_entries {
            entries.shift_remove_index(0);
        }
        entries.insert(
            ticket.clone(),
            TicketEntry {
                token: clean.to_owned(),
                expires_at: now + self.ttl_s,
            },
        );
        Ok(ticket)
    }

    /// Atomically validates (constant-time) and consumes `candidate`.
    #[must_use]
    pub fn consume(&self, candidate: &str) -> Option<String> {
        let clean = candidate.trim();
        if clean.is_empty() {
            return None;
        }
        let now = self.clock.monotonic();
        let mut entries = self.lock();
        purge_expired(&mut entries, now);
        let mut matched_key: Option<String> = None;
        for stored_key in entries.keys() {
            if bool::from(stored_key.as_bytes().ct_eq(clean.as_bytes())) {
                matched_key = Some(stored_key.clone());
            }
        }
        let key = matched_key?;
        entries.shift_remove(&key).map(|entry| entry.token)
    }

    fn lock(&self) -> MutexGuard<'_, IndexMap<String, TicketEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn purge_expired(entries: &mut IndexMap<String, TicketEntry>, now: f64) {
    entries.retain(|_, entry| entry.expires_at > now);
}

fn generate_ticket() -> Result<String, getrandom::Error> {
    let mut raw = Zeroizing::new([0_u8; TICKET_RANDOM_BYTES]);
    getrandom::getrandom(raw.as_mut())?;
    Ok(URL_SAFE_NO_PAD.encode(raw.as_slice()))
}

/// Returns `true` iff `ip` is a loopback IP address (including IPv4-mapped
/// IPv6 loopback addresses such as `::ffff:127.0.0.1`).
#[must_use]
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Returns `true` iff `host` is a loopback IP address or `"localhost"`.
#[must_use]
pub fn is_loopback_peer(host: &str) -> bool {
    let text = host.trim();
    if text.is_empty() {
        return false;
    }
    if text.eq_ignore_ascii_case("localhost") {
        return true;
    }
    text.parse::<IpAddr>().is_ok_and(is_loopback_ip)
}

/// Returns `true` iff the direct TCP peer is loopback and neither
/// `X-Forwarded-For` nor `Forwarded` headers are present.
#[must_use]
pub fn is_loopback_request(headers: &HeaderMap, peer: Option<IpAddr>) -> bool {
    let has_forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .any(|value| !value.as_bytes().is_empty())
        || headers
            .get_all("forwarded")
            .iter()
            .any(|value| !value.as_bytes().is_empty());
    if has_forwarded {
        return false;
    }
    peer.is_some_and(is_loopback_ip)
}

fn cookie_value(value: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~:".contains(c);
    if value.chars().all(token) {
        return value.to_owned();
    }
    let mut quoted = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            c if token(c) || " ()/<=>?@[]{}".contains(c) => quoted.push(c),
            c => {
                let code = u32::from(c);
                if code < 256 {
                    let _ = write!(quoted, "\\{code:03o}");
                } else {
                    for byte in c.to_string().bytes() {
                        let _ = write!(quoted, "\\{byte:03o}");
                    }
                }
            }
        }
    }
    quoted.push('"');
    quoted
}

fn exchange_ticket_response(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    is_https: bool,
    ticket: &str,
) -> Response {
    if !is_loopback_request(headers, peer) {
        return ApiError::forbidden("forbidden").into_response();
    }
    let Some(token) = state.login_tickets.consume(ticket) else {
        return ApiError::detail(StatusCode::UNAUTHORIZED, "invalid or expired ticket")
            .into_response();
    };
    let prefix = mount_prefix(&state.config.ui.app_path);
    let target = if prefix.is_empty() {
        "/".to_owned()
    } else {
        format!("{prefix}/")
    };
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    if let Ok(location) = HeaderValue::from_str(&target) {
        response.headers_mut().insert(LOCATION, location);
    }
    let secure = if is_https { "; Secure" } else { "" };
    let cookie_str = format!(
        "{}={}; HttpOnly; SameSite=Strict; Path=/{secure}",
        state.config.auth.token_cookie,
        cookie_value(&token)
    );
    if let Ok(mut cookie) = HeaderValue::from_str(&cookie_str) {
        cookie.set_sensitive(true);
        response.headers_mut().append(SET_COOKIE, cookie);
    }
    response
}

fn first_ticket_param(query: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == "ticket")
        .map(|(_, value)| value.into_owned())
}

/// Intercepts `GET {app_path}/?ticket=<t>` (and `GET {app_path}?ticket=<t>`)
/// before route authentication runs.
pub(super) fn intercept_app_ticket(state: &AppState, request: &Request) -> Option<Response> {
    if *request.method() != Method::GET {
        return None;
    }
    let query = request.uri().query()?;
    let prefix = mount_prefix(&state.config.ui.app_path);
    let path = request.uri().path();
    let matches_app = if prefix.is_empty() {
        path == "/"
    } else {
        path == prefix || path.strip_prefix(prefix) == Some("/")
    };
    if !matches_app {
        return None;
    }
    let ticket = first_ticket_param(query)?;
    let peer = request
        .extensions()
        .get::<Peer>()
        .map(|Peer(addr)| addr.ip());
    let is_https = request.uri().scheme_str() == Some("https");
    Some(exchange_ticket_response(
        state,
        request.headers(),
        peer,
        is_https,
        &ticket,
    ))
}

/// Registers `GET /auth/ticket` and `POST /auth/ticket`.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state).public(
        "/auth/ticket",
        get(exchange_login_ticket).post(mint_login_ticket),
    )
}

async fn exchange_login_ticket(State(state): State<AppState>, request: Request) -> Response {
    let ticket = request
        .uri()
        .query()
        .and_then(first_ticket_param)
        .unwrap_or_default();
    let peer = request
        .extensions()
        .get::<Peer>()
        .map(|Peer(addr)| addr.ip());
    let is_https = request.uri().scheme_str() == Some("https");
    exchange_ticket_response(&state, request.headers(), peer, is_https, &ticket)
}

async fn mint_login_ticket(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, ApiError> {
    let peer = request
        .extensions()
        .get::<Peer>()
        .map(|Peer(addr)| addr.ip());
    if !is_loopback_request(request.headers(), peer) {
        return Err(ApiError::forbidden("forbidden"));
    }
    let auth_req = AuthRequest::from_headers(request.headers(), peer);
    let Some(token) = extract_bearer_token(&auth_req) else {
        return Err(ApiError::unauthenticated());
    };
    let principal = state
        .identity
        .authenticate(&auth_req)
        .await
        .unwrap_or_else(|error| {
            super::log_error(&format!("identity_provider_failed error={error}"));
            None
        })
        .filter(|principal| principal.subject_id != ANONYMOUS);
    if principal.is_none() {
        return Err(ApiError::unauthenticated());
    }
    let ticket = state
        .login_tickets
        .issue(token)
        .map_err(|error| ApiError::internal("issue_login_ticket", &error, SERVER_FAILED))?;
    let prefix = mount_prefix(&state.config.ui.app_path);
    let login_path = if prefix.is_empty() {
        format!("/?ticket={ticket}")
    } else {
        format!("{prefix}/?ticket={ticket}")
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let expires_in = state.login_tickets.ttl_s().max(0.0) as u64;
    json_of(
        StatusCode::OK,
        &json!({
            "ticket": ticket,
            "url": login_path,
            "expires_in": expires_in,
        }),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::sync::Arc;

    use super::*;
    use crate::hub::ManualClock;

    #[test]
    fn store_issue_and_single_use_consume() {
        let clock = Arc::new(ManualClock::new(1000.0));
        let store = LoginTicketStore::new(120.0, 256, clock).unwrap();
        let ticket = store.issue("  my-secret-token  ").unwrap();
        assert_eq!(ticket.len(), 43); // 32 random bytes base64url no-pad = 43 chars
        assert_eq!(store.len(), 1);
        assert_eq!(store.consume(&ticket).as_deref(), Some("my-secret-token"));
        assert!(store.is_empty());
        // Single-use: second consume fails.
        assert_eq!(store.consume(&ticket), None);
    }

    #[test]
    fn store_expires_after_ttl() {
        let clock = Arc::new(ManualClock::new(1000.0));
        let store = LoginTicketStore::new(120.0, 256, Arc::clone(&clock) as SharedClock).unwrap();
        let ticket = store.issue("tok").unwrap();
        clock.set_monotonic(119.5);
        assert_eq!(store.len(), 1);
        clock.set_monotonic(120.0);
        assert_eq!(store.len(), 0);
        assert_eq!(store.consume(&ticket), None);
    }

    #[test]
    fn store_evicts_oldest_at_capacity() {
        let clock = Arc::new(ManualClock::new(1000.0));
        let store = LoginTicketStore::new(120.0, 2, clock).unwrap();
        let t1 = store.issue("tok1").unwrap();
        let t2 = store.issue("tok2").unwrap();
        let t3 = store.issue("tok3").unwrap();
        assert_eq!(store.len(), 2);
        assert_eq!(store.consume(&t1), None);
        assert_eq!(store.consume(&t2).as_deref(), Some("tok2"));
        assert_eq!(store.consume(&t3).as_deref(), Some("tok3"));
    }

    #[test]
    fn store_validates_inputs() {
        let clock = new_real_clock();
        assert!(LoginTicketStore::new(0.0, 10, Arc::clone(&clock)).is_err());
        assert!(LoginTicketStore::new(-1.0, 10, Arc::clone(&clock)).is_err());
        assert!(LoginTicketStore::new(f64::NAN, 10, Arc::clone(&clock)).is_err());
        assert!(LoginTicketStore::new(10.0, 0, Arc::clone(&clock)).is_err());
        let store = LoginTicketStore::default();
        assert!(store.issue("   ").is_err());
        assert_eq!(store.consume("   "), None);
    }

    #[test]
    fn loopback_peer_and_request_checks() {
        assert!(is_loopback_peer("127.0.0.1"));
        assert!(is_loopback_peer("127.0.0.42"));
        assert!(is_loopback_peer("::1"));
        assert!(is_loopback_peer("::ffff:127.0.0.1"));
        assert!(is_loopback_peer("localhost"));
        assert!(is_loopback_peer("LOCALHOST"));
        assert!(!is_loopback_peer(""));
        assert!(!is_loopback_peer("198.51.100.1"));
        assert!(!is_loopback_peer("::ffff:198.51.100.1"));
        assert!(!is_loopback_peer("example.com"));

        let loopback_v4 = Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let loopback_v6 = Some(IpAddr::V6(Ipv6Addr::LOCALHOST));
        let remote = Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)));

        let empty = HeaderMap::new();
        assert!(is_loopback_request(&empty, loopback_v4));
        assert!(is_loopback_request(&empty, loopback_v6));
        assert!(!is_loopback_request(&empty, remote));
        assert!(!is_loopback_request(&empty, None));

        let mut xff = HeaderMap::new();
        xff.insert("x-forwarded-for", HeaderValue::from_static("127.0.0.1"));
        assert!(!is_loopback_request(&xff, loopback_v4));

        let mut fwd = HeaderMap::new();
        fwd.insert("forwarded", HeaderValue::from_static("for=127.0.0.1"));
        assert!(!is_loopback_request(&fwd, loopback_v4));
    }
}
