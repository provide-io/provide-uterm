// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The list of route groups, and [`RouteGroup`], through which each adds its
//! routes. The module documentation of [`server`](super) explains how.

use std::sync::Arc;

use axum::middleware::from_fn_with_state;
use axum::routing::MethodRouter;
use axum::Router;
use futures_util::future::BoxFuture;
use tokio::sync::watch;

use super::auth::{require_http, require_websocket, require_worker_access, WorkerAccess};
use super::error::ApiError;
use super::state::AppState;

/// Every group of routes, one line each. A group's file holds
/// `pub(crate) fn routes(state: &AppState) -> RouteGroup`.
pub(super) fn all(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
        .merge(super::routes_health::routes(state)) // health, readiness, posture
        .merge(super::login_tickets::routes(state)) // one-time loopback login tickets
        .merge(super::routes_sessions::routes(state)) // sessions, profiles
        .merge(super::routes_admin::routes(state)) // API keys, approvals, webhooks
        .merge(super::routes_pages::routes(state)) // UI pages, SSE, fan-out
        .merge(super::ws_browser::routes(state)) // browser WebSocket
        .merge(super::ws_worker::routes(state)) // worker WebSocket, bridge REST, sweeps
        .merge(super::gateways::routes(state)) // SSH gateways, registered SSH keys
        .merge(super::routes_tunnels::routes(state)) // tunnels and their shares
        .merge(super::routes_platform::routes(state)) // graphical targets, PAM, discovery
        .merge(super::audit::routes(state)) // remembering the audit chain's head
}

/// A loop that runs while the server does. It must end when the receiver turns
/// `true`; the server aborts it otherwise.
pub type BackgroundLoop =
    Arc<dyn Fn(AppState, watch::Receiver<bool>) -> BoxFuture<'static, ()> + Send + Sync>;

/// Routes with their access rules, and the loops that belong to them.
///
/// A route is authenticated unless [`RouteGroup::public`] says otherwise. The
/// check runs once path and method have matched, so a 404 or 405 comes before
/// a 401, as in the reference; [`RouteGroup::route_of_every_method`] is the
/// exception. Paths use axum's `{name}` syntax.
///
/// Adding a route panics when its path is malformed or taken. That happens
/// while the server is built, never on a request.
#[must_use]
pub struct RouteGroup {
    router: Router<AppState>,
    /// What was added to `router`, which does not tell.
    paths: Vec<String>,
    state: AppState,
    loops: Vec<BackgroundLoop>,
}

impl std::fmt::Debug for RouteGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouteGroup")
            .field("paths", &self.paths)
            .field("loops", &self.loops.len())
            .finish_non_exhaustive()
    }
}

impl RouteGroup {
    /// A group without routes.
    pub fn new(state: &AppState) -> Self {
        Self {
            router: Router::new(),
            paths: Vec::new(),
            state: state.clone(),
            loops: Vec::new(),
        }
    }

    /// Handlers for authenticated callers. Under `/worker/` they are for admins
    /// only: state a session capability with [`RouteGroup::worker_route`].
    pub fn route(self, path: &str, handlers: MethodRouter<AppState>) -> Self {
        if path.starts_with("/worker/") {
            return self.worker_route(path, WorkerAccess::Admin, handlers);
        }
        let handlers = handlers.route_layer(from_fn_with_state(self.state.clone(), require_http));
        self.public(path, handlers)
    }

    /// Handlers for authenticated callers, at a path whose other methods answer
    /// 405 to them alone, as where the reference has several routes for a path.
    pub fn route_of_every_method(self, path: &str, handlers: MethodRouter<AppState>) -> Self {
        let handlers = handlers.layer(from_fn_with_state(self.state.clone(), require_http));
        self.public(path, handlers)
    }

    /// Handlers for callers with `access` to the session `{worker_id}` names.
    pub fn worker_route(
        self,
        path: &str,
        access: WorkerAccess,
        handlers: MethodRouter<AppState>,
    ) -> Self {
        let rule = (self.state.clone(), access);
        let handlers = handlers
            .route_layer(from_fn_with_state(rule, require_worker_access))
            .route_layer(from_fn_with_state(self.state.clone(), require_http));
        self.public(path, handlers)
    }

    /// Handlers for anyone, without a principal.
    pub fn public(mut self, path: &str, handlers: MethodRouter<AppState>) -> Self {
        self.router = self.router.route(path, handlers);
        self.paths.push(path.to_owned());
        self
    }

    /// A WebSocket endpoint: a `get` handler taking
    /// [`WsUpgrade`](super::WsUpgrade). Anything but a handshake is a 404.
    pub fn websocket(self, path: &str, handler: MethodRouter<AppState>) -> Self {
        let check = from_fn_with_state(self.state.clone(), require_websocket);
        let handler = handler
            .route_layer(check)
            .fallback(|| async { ApiError::not_found("Not Found") });
        self.public(path, handler)
    }

    /// A loop to run while the server does.
    pub fn background(mut self, run: BackgroundLoop) -> Self {
        self.loops.push(run);
        self
    }

    /// The path of every route, in axum's syntax.
    #[must_use]
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// Both groups' routes and loops.
    pub fn merge(mut self, other: Self) -> Self {
        self.router = self.router.merge(other.router);
        self.paths.extend(other.paths);
        self.loops.extend(other.loops);
        self
    }

    /// The router, with its state, and the loops.
    pub(super) fn finish(self) -> (Router, Vec<BackgroundLoop>) {
        let router = self
            .router
            .fallback(|| async { ApiError::not_found("Not Found") })
            .with_state(self.state);
        (router, self.loops)
    }
}
