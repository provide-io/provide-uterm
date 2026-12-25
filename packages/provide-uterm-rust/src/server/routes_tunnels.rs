// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tunnels, their WebSocket and their shares.
//!
//! Go: `routes_tunnels*.go`, `ws_tunnel.go`, `tunnel_share_auth.go`.

use super::routes::RouteGroup;
use super::state::AppState;
use crate::serverauth::{AuthRequest, Principal};

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
}

/// Who a tunnel share cookie or token makes the caller, on the paths a share
/// opens. Asked before the identity provider, for every authenticated route
/// and WebSocket; `path` is decoded.
pub(super) fn resolve_share_principal(
    _state: &AppState,
    _path: &str,
    _request: &AuthRequest,
) -> Option<Principal> {
    None
}

/// Who a tunnel's worker token makes the caller, on `/tunnel/{worker_id}`.
/// Asked for WebSocket connections only.
pub(super) fn resolve_tunnel_worker(
    _state: &AppState,
    _path: &str,
    _request: &AuthRequest,
) -> Option<Principal> {
    None
}
