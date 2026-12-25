// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `GET /ws/browser/{worker_id}/term`: watching a worker, typing into it and
//! taking it over.
//!
//! Go: `ws_browser*.go`. Python: `bridge/routes/browser_handlers.py`,
//! `websockets_browser.py`, `websockets_impl.py` and `bridge/hub/resume.py`.
//!
//! # Differences from the reference
//!
//! - A message over the size limit ends the connection with 1009 instead of
//!   being skipped, which left the stream without its framing.
//! - A control frame without a type counts against the control limit too.
//! - A frame with a number that is not finite is dropped: the reference passes
//!   it on as `Infinity`, which browsers cannot read.
//! - A `fanout_send` whose group or command is no text is answered with an
//!   error; the reference's connection died of it.
//! - A resume whose token store fails costs the resume, not the connection.

mod dispatch;
mod hijack;
mod resume;
mod shared;
mod socket;

use axum::routing::get;

use super::routes::RouteGroup;
use super::state::AppState;

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state).websocket("/ws/browser/{worker_id}/term", get(socket::term))
}
