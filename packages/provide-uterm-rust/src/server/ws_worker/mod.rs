// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The worker WebSocket, the REST bridge to a hijacked worker, its graphical
//! console, and the maintenance sweeps.
//!
//! Go: `ws_worker.go`, `bridge_helpers.go`, `bridge_rest.go`,
//! `bridge_rest2.go`, `sweeps.go`. Python: `bridge/routes/websockets_impl.py`,
//! `websockets_worker.py`, `rest.py`, `rest_workerctl.py`, `rest_gui.py` and
//! `app/factory_sweeps.py`.
//!
//! # Differences from the reference
//!
//! - A message over the size limit ends the connection with 1009 instead of
//!   being skipped, which left the stream without its framing.
//! - `GET .../events` gives each caller what the output policy lets that caller
//!   read, as `GET .../snapshot` does.
//! - `POST .../send` is judged by the input policy like a browser's typing.
//! - A failing output policy costs the frame it was asked about, not the
//!   worker's connection.
//! - An RFB console is dialled at the address the egress rules approved.

mod body;
mod console;
mod departure;
mod frames;
mod gui;
mod hijack;
mod keepalive;
mod served;
mod socket;
mod sweeps;
#[cfg(test)]
mod tests;
mod workerctl;

use std::sync::Arc;

use axum::routing::{get, post};
use axum::Extension;

pub(super) use departure::see_through;
pub(super) use frames::snapshot;
pub(super) use hijack::end_lease;
pub(super) use keepalive::{finish, housekeeping, Activity, Ending};

use super::routes::RouteGroup;
use super::state::AppState;
use super::WorkerAccess::{Admin, Hijack, Mode, Read};

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    let served = Extension(Arc::new(served::Served::default()));
    let group = RouteGroup::new(state)
        .websocket("/ws/worker/{worker_id}/term", get(socket::term))
        .worker_route(
            "/worker/{worker_id}/hijack/acquire",
            Hijack,
            post(hijack::acquire),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/heartbeat",
            Hijack,
            post(hijack::heartbeat),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/snapshot",
            Read,
            get(hijack::snapshot).layer(served),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/events",
            Read,
            get(hijack::events),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/send",
            Hijack,
            post(hijack::send),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/step",
            Hijack,
            post(hijack::step),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/release",
            Hijack,
            post(hijack::release),
        )
        .worker_route(
            "/worker/{worker_id}/input_mode",
            Mode,
            post(workerctl::input_mode),
        )
        .worker_route(
            "/worker/{worker_id}/disconnect_worker",
            Admin,
            post(workerctl::disconnect_worker),
        );
    sweeps::add(gui::add(group))
}
