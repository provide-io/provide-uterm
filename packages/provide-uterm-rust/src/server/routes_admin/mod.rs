// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! API keys, approvals, viewers, webhooks and recording administration.
//!
//! Go: `routes_apikeys.go`, `routes_approvals.go`, `approvals_flow.go`,
//! `routes_viewers.go`, `routes_webhooks.go`, `server_webhooks.go`,
//! `recording_webhook.go`, `server_recording.go`, `server_egress*.go`.

use super::routes::RouteGroup;
use super::state::AppState;

mod api_keys;
mod approvals;
mod file_response;
mod ranges;
mod recording;
mod recording_webhook;
mod viewers;
mod webhook_delivery;
mod webhook_guard;
mod webhook_registry;
mod webhooks;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod webhook_dials;

pub use recording_webhook::WebhookRecordingStore;
pub(super) use webhook_guard::WebhookGuard;
pub use webhook_registry::{ShareCheck, WebhookOptions, WebhookRegistry};

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    let group = RouteGroup::new(state);
    let group = api_keys::routes(group);
    let group = approvals::routes(group);
    let group = viewers::routes(group);
    let group = webhooks::routes(group);
    recording::routes(group)
}
