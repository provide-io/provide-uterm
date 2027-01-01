// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `server` — the hosted terminal server: HTTP and WebSocket routes over the
//! hub.
//!
//! Port of the Go `server` package and of the Python
//! `provide.uterm.server.app`. This part is the core: state, authentication,
//! the middleware, the helpers. The routes live in groups, one file each.
//!
//! # Putting a server together
//!
//! ```no_run
//! use std::sync::Arc;
//! use provide_uterm::hub::new_real_clock;
//! use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
//! use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
//! use provide_uterm::serverconfig::UtermServerConfig;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let mut config = UtermServerConfig::default();
//! let declared = config.auth.mode.clone();
//! validate_startup(&mut config, &DevIdpOptions::default())?;
//!
//! let core = ServerCore::new(&config, new_real_clock(), |_hub| {})?;
//! let registry = Arc::new(MemoryRegistry::new()); // `cli` brings the real one
//! let address = (config.server.host.clone(), 0);
//! let server = ServerBuilder::new(config, core, registry)
//!     .declared_auth_mode(declared)
//!     .build();
//!
//! let listener = tokio::net::TcpListener::bind(address).await?;
//! server.serve(listener, std::future::pending()).await;
//! # Ok(())
//! # }
//! ```
//!
//! [`ServerCore`] comes first because the registry needs the hub, and the hub
//! asks the registry who may watch what.
//!
//! # Writing a route group
//!
//! A group is one file with `pub(crate) fn routes(state: &AppState) ->
//! RouteGroup`, named in the list in `routes.rs`. The files exist; filling one
//! touches no other. A group that outgrows its file becomes a directory with
//! the same name.
//!
//! ```
//! use axum::extract::State;
//! use axum::http::StatusCode;
//! use axum::response::Response;
//! use axum::routing::{get, post};
//! use provide_uterm::server::{
//!     json_of, ApiError, AppState, AuthPrincipal, HijackPath, PathId, QueryParams, RouteGroup,
//!     WorkerAccess,
//! };
//!
//! pub fn routes(state: &AppState) -> RouteGroup {
//!     RouteGroup::new(state)
//!         .route("/api/sessions/{session_id}/events", get(events))
//!         .worker_route(
//!             "/worker/{worker_id}/hijack/{hijack_id}/step",
//!             WorkerAccess::Hijack,
//!             post(step),
//!         )
//! }
//!
//! async fn events(
//!     State(state): State<AppState>,
//!     principal: AuthPrincipal,
//!     PathId(id): PathId,
//!     mut query: QueryParams,
//! ) -> Result<Response, ApiError> {
//!     let limit = query.int("limit", 200, 1, Some(500));
//!     query.check()?;
//!     state.readable_session(&principal, &id).await?;
//!     let limit = usize::try_from(limit).unwrap_or(0);
//!     let events = state.registry.events(&id, limit).await;
//!     let events = events.map_err(|error| ApiError::from_registry(&id, &error))?;
//!     json_of(StatusCode::OK, &events)
//! }
//!
//! async fn step(path: HijackPath) -> Result<Response, ApiError> {
//!     Err(ApiError::error(StatusCode::CONFLICT, format!("no lease {}", path.hijack_id)))
//! }
//! ```
//!
//! **Access.** [`RouteGroup::route`] authenticates; [`RouteGroup::worker_route`]
//! also checks the caller's rights to the worker's session;
//! [`RouteGroup::websocket`] authenticates a handshake;
//! [`RouteGroup::public`] does nothing. `tests/server_access.rs` lists every
//! route by which it is, and fails for one it does not know. Inside a handler,
//! [`ServerState::readable_session`] and [`ServerState::mutable_session`] judge
//! a session ([`ServerState::drivable_session`] its terminal, where a tunnel's
//! control link counts too), [`AdminPrincipal`] admits admins only and
//! [`AuthPrincipal::require_any_role`] certain roles.
//!
//! **Extractors.** [`State<AppState>`](axum::extract::State),
//! [`AuthPrincipal`], [`AdminPrincipal`], [`QueryParams`], [`JsonBody`],
//! [`WsUpgrade`], and for the ids in a path the one with the reference's rule for
//! that route: [`PathId`] and [`PathIds`] for what is in its shared route table
//! (sessions, profiles, tunnels, webhooks, recordings), [`SessionId`] for the
//! session routes that are not (pages, previous sessions, viewers),
//! [`WorkerId`] and [`HijackPath`] for the bridge.
//! Do not take axum's `Json`, `Query` or `Path`: their refusals are plain text.
//! `JsonBody` goes last, as it consumes the request.
//!
//! **Answers.** [`json_response`] and [`json_of`] write the reference's bytes.
//! Refusals are [`ApiError`]s: [`ApiError::detail`] for `/api`,
//! [`ApiError::error`] for `/worker` and fan-out, [`ApiError::invalid`] for a
//! list, [`ApiError::internal`] for a fault, whose cause is logged and never
//! sent.
//!
//! **Time.** Bodies are bounded in size ([`MAX_BODY_BYTES`]) and time
//! ([`BODY_TIMEOUT`]). There is no limit on a handler as a whole, since long
//! polls and event streams have none that fits: bound what you wait for, and
//! stop at [`ServerState::stopping`].
//!
//! **WebSocket connections.** The handler takes a [`WsUpgrade`] and returns
//! [`WsUpgrade::accept`], whose closure gets a [`WsSender`] and a [`WsReader`].
//! `AppState::admit_browser` and [`worker_conn`] turn the sender into what
//! the hub registers. [`encode_message`] and [`FrameReader`] do the framing.
//! End with [`WsReader::close`]. The reader ends by itself when the server
//! stops; a handler waiting for anything else must watch
//! [`ServerState::stopping`].
//!
//! **Audit.** A handler that changes something for a caller records it with
//! `audit::Audit { … }.record(&state).await`, which writes the log line and, with
//! `audit.chain_enabled`, the [`AuditChain`](crate::audit::AuditChain). Nothing else writes either.
//!
//! **Loops.** A sweep is a [`RouteGroup::background`] loop.
//!
//! **Tests.** `tests/server_support/mod.rs` starts a server on an ephemeral
//! port and calls it as a chosen user.
//!
//! # Differences from the reference
//!
//! - Ids of sessions and workers are at most [`MAX_ID_BYTES`] bytes long.
//! - A path with a trailing slash is a 404, not a redirect.
//! - An id with an encoded slash is a 422, not a 404.
//! - A malformed JSON body's 422 does not say where it is malformed.
//! - An empty audit chain has no head to remember, so that a restart before the
//!   first record raises no alarm.
//! - `server.allowed_origins` ignores a trailing slash for CORS as well.
//! - An `x-request-id` that is not short printable ASCII is replaced.
//! - Without a session definition, only an admin of the whole server counts as
//!   an admin; the reference also accepts one confined to another session.

mod audit;
mod auth;
mod authorizers;
mod body;
mod connection;
mod core;
mod cors;
mod definition;
mod error;
mod gateways;
mod login_tickets;
mod metrics;
mod middleware;
mod models;
pub(crate) mod pathvalidate;
pub(crate) mod places;
mod posture;
mod presence;
mod query;
mod registry;
mod registry_memory;
mod resume_store;
mod routes;
mod routes_admin;
mod routes_health;
mod routes_pages;
mod routes_platform;
mod routes_sessions;
mod routes_tunnels;
mod serve;
mod state;
mod testmode;
mod unused;
mod ushell_web;
mod visits;
mod ws_browser;
mod ws_conn;
mod ws_worker;
mod wsframe;

pub use self::core::ServerCore;
pub use auth::{AdminPrincipal, AuthPrincipal, WorkerAccess};
pub(crate) use body::with_whole_body;
pub use body::{read_body, BodyShape, JsonBody, BODY_TIMEOUT, MAX_BODY_BYTES};
pub use definition::{create_definition, update_definition};
pub use error::{
    json_of, json_response, ApiError, Invalid, GUI_FAILED, HUB_FAILED, SERVER_FAILED,
    SESSION_FAILED,
};
pub use gateways::{validate_gateways, GatewaySettingsError};
pub use login_tickets::{
    is_loopback_ip, is_loopback_peer, is_loopback_request, LoginTicketError, LoginTicketStore,
    DEFAULT_MAX_TICKETS, DEFAULT_TICKET_TTL_S,
};
pub use metrics::{Metrics, INITIAL_METRICS};
pub use middleware::RequestId;
pub use models::{
    SessionAnnotation, SessionLifecycle, SessionListItem, SessionStatus, WatchParams,
};
pub use pathvalidate::{
    invalid_path_param, is_valid_hijack_id, is_valid_id, is_valid_route_id, HijackPath, PathId,
    PathIds, SessionId, WorkerId, HIJACK_ID_PATTERN, ID_PATTERN, MAX_ID_BYTES, MAX_ROUTE_ID_BYTES,
};
pub use places::DRAIN_TIMEOUT;
pub use posture::security_posture;
pub use query::QueryParams;
pub use registry::{
    RegistryError, RegistryResult, SessionListener, SessionRegistry, WebhookManager,
    WebhookRejected, WebhookRequest,
};
pub use registry_memory::MemoryRegistry;
pub use resume_store::ControlPlaneResumeStore;
pub use routes::{BackgroundLoop, RouteGroup};
pub use routes_admin::{ShareCheck, WebhookOptions, WebhookRecordingStore, WebhookRegistry};
pub(crate) use routes_pages::terminal_page;
pub use routes_platform::{seed_graphical_targets, GraphicalTargetBody, SeedError};
pub use routes_tunnels::TunnelMessage;
pub use serve::{Server, HEADER_TIMEOUT, MAX_CONNECTIONS, MAX_HEAD_BYTES, ON_STARTED_TIMEOUT};
pub use state::{AppState, RoutesFn, ServerBuilder, ServerState, StartedHook};
pub use testmode::TEST_MODE_ENV;
pub use ushell_web::ushell_web;
pub(crate) use ws_conn::Handshake;
pub use ws_conn::{
    worker_conn, AdmittedBrowser, WsMessage, WsReader, WsSender, WsUpgrade, CLOSE_GRACE,
    CLOSE_TIMEOUT,
};
pub use wsframe::{encode_message, encode_typed, FrameReader};

#[cfg(test)]
mod tests;

const LOGGER: &str = "uterm.server";

fn log_error(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).error(message);
}

fn log_warn(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).warn(message);
}

fn log_info(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).info(message);
}
