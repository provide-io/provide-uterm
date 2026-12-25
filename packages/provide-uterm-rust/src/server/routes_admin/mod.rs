// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! API keys, approvals, viewers, webhooks and recording administration.
//!
//! Go: `routes_apikeys.go`, `routes_approvals.go`, `approvals_flow.go`,
//! `routes_viewers.go`, `routes_webhooks.go`, `server_webhooks.go`,
//! `recording_webhook.go`, `server_recording.go`, `server_egress*.go`.

use super::error::ApiError;
use super::routes::RouteGroup;
use super::state::AppState;

mod api_keys;
mod approvals;
mod audit;
mod file_response;
mod outbound;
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

pub use recording_webhook::WebhookRecordingStore;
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

/// Longest id in a path of the reference's route registry (`api_routes.py`),
/// which is stricter than the core's `PathId`.
const MAX_PATH_ID: usize = 64;

/// Holds the ids of a path to the registry's `[A-Za-z0-9_-]{1,64}`.
fn registry_ids(ids: &[&str]) -> Result<(), ApiError> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    let well_formed = |id: &&str| (1..=MAX_PATH_ID).contains(&id.len()) && id.bytes().all(plain);
    if ids.iter().all(well_formed) {
        Ok(())
    } else {
        Err(ApiError::unprocessable("invalid route path parameters"))
    }
}

/// `int(text)`: surrounding space, a sign, and single underscores between
/// digits are fine. One that does not fit counts as the nearest that does.
fn python_int(text: &str) -> Option<i64> {
    let text = crate::pycompat::strip(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut value: i64 = 0;
    let mut after_digit = false;
    for byte in digits.bytes() {
        match byte {
            b'0'..=b'9' => {
                value = value
                    .saturating_mul(10)
                    .saturating_add(i64::from(byte - b'0'));
                after_digit = true;
            }
            b'_' if after_digit => after_digit = false,
            _ => return None,
        }
    }
    after_digit.then_some(if negative { -value } else { value })
}
