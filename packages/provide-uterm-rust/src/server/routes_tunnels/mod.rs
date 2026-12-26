// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tunnels, their WebSocket and their shares.
//!
//! Go: `routes_tunnels*.go`, `ws_tunnel.go`, `tunnel_share_auth.go`. Reference:
//! `server/routes/tunnels.py`, `server/app/factory_tunnel_auth.py`,
//! `tunnel/fastapi_routes.py`.
//!
//! Differences from the reference:
//!
//! - An agent's HTTP messages must have a type starting with `http`; any other
//!   could pass for one of the server's own control frames.
//! - Only a worker token serves a tunnel, and one that has expired does not.
//!   The reference takes anybody signed in when no token is configured.
//! - A character split between two messages of an agent survives.
//! - A message larger than the hub's limit ends the connection (1009) instead
//!   of being skipped.

mod create;
mod frame;
mod share;
#[cfg(test)]
mod tests;
mod ws;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::{delete, get, post};

use super::routes::{BackgroundLoop, RouteGroup};
use super::state::AppState;

pub use frame::TunnelMessage;
#[cfg(test)]
pub(super) use share::{agent_of, Agent};
pub(super) use share::{resolve_share_principal, resolve_tunnel_worker, ShareLink};

/// How often expired tokens and invites are dropped.
const SWEEP: Duration = Duration::from_secs(60);

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
        .route("/api/connect", post(create::quick_connect))
        .route("/api/tunnels", post(create::create_tunnel))
        .route(
            "/api/tunnels/{tunnel_id}/tokens",
            delete(create::revoke_tokens),
        )
        .route(
            "/api/tunnels/{tunnel_id}/tokens/rotate",
            post(create::rotate_tokens),
        )
        .public("/s/{session_id}", get(share::short_link))
        .websocket("/tunnel/{worker_id}", get(ws::connect))
        .background(sweep())
}

fn sweep() -> BackgroundLoop {
    Arc::new(|state, mut stop| {
        Box::pin(async move {
            loop {
                tokio::select! {
                    _ = stop.wait_for(|stop| *stop) => return,
                    () = tokio::time::sleep(SWEEP) => sweep_once(&state),
                }
            }
        })
    })
}

/// Forgets what has expired. Expired tokens are refused with or without this.
/// Those of a tunnel whose agent is there stay: it is what the agent came with,
/// and lets no other one in.
pub(super) fn sweep_once(state: &AppState) {
    let now = state.clock.wall();
    state.tunnels.sweep_expired(now);
    for id in state.tunnels.list_tokens().into_keys() {
        // Read again: the tokens may have been rotated meanwhile.
        let current = state.tunnels.get_token(&id);
        let is_over = current.is_some_and(|record| now > record.expires_at);
        if is_over && !state.visits.has_agent(&id) {
            state.tunnels.delete_token(&id);
            state.tunnels.discard_invites_for_session(&id);
        }
    }
}
