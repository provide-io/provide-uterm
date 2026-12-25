// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The browser WebSocket.
//!
//! Go: `ws_browser*.go`.

use super::routes::RouteGroup;
use super::state::AppState;

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
}
