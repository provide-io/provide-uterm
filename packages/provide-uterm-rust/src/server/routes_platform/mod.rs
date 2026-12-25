// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphical targets, PAM events and discovery.
//!
//! Go: `routes_graphical.go`, `bridge_rest_gui_vnc.go`, `server_pam*.go`,
//! `server_discovery.go`. Reference: `server/graphical_routes.py`,
//! `server/bridge/routes/ws_gui_vnc.py`, `server/routes/pam_events.py`,
//! `server/pam_*.py`, `server/capture_adopt.py`, `server/discovery.py`.
//!
//! Differences from the reference:
//!
//! - A caller changing another tenant's static target is told that there is
//!   none, not that it is immutable.
//! - An IPv6 endpoint is shown in brackets, so it can be sent back.
//! - The console relay looks for its target in the caller's tenant only,
//!   needs `graphical.session.attach` on the session besides its lease, dials
//!   only addresses the egress rules allow, and drops input once the lease is
//!   gone. It always verifies TLS: `tls_insecure` is not honoured. It relays
//!   litevirt too.
//! - The PAM relay listens to the session through the hub. The reference reads
//!   the login's terminal itself, and so takes output away from the session.

mod discovery;
mod endpoint;
#[cfg(unix)]
mod pam;
mod pam_events;
mod seed;
mod target_body;
mod targets;
mod vnc;
mod vnc_relay;

use axum::routing::{get, post};

use super::routes::RouteGroup;
use super::state::AppState;

pub use seed::{seed_graphical_targets, SeedError};
pub use target_body::GraphicalTargetBody;

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    let group = RouteGroup::new(state)
        .route(
            "/api/graphical-targets",
            get(targets::list).post(targets::create),
        )
        .route(
            "/api/graphical-targets/{target_id}",
            get(targets::read)
                .put(targets::update)
                .delete(targets::remove),
        )
        .route("/api/pam-events", post(pam_events::ingest))
        .websocket(
            "/worker/{worker_id}/hijack/{hijack_id}/gui/vnc",
            get(vnc::connect),
        )
        .background(discovery::heartbeat());
    #[cfg(unix)]
    let group = group.background(pam::integration());
    group
}

/// `prefix` and twelve random hexadecimal digits.
fn random_id(prefix: &str) -> Result<String, getrandom::Error> {
    let mut random = [0; 6];
    getrandom::getrandom(&mut random)?;
    Ok(format!("{prefix}{}", hex::encode(random)))
}
