// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! API keys, approvals, viewers, webhooks and recording administration.
//!
//! Go: `routes_apikeys.go`, `routes_approvals.go`, `approvals_flow.go`,
//! `routes_viewers.go`, `routes_webhooks.go`, `server_webhooks.go`,
//! `recording_webhook.go`, `server_recording.go`, `server_egress*.go`.

use super::routes::RouteGroup;
use super::state::AppState;

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
}
