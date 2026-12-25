// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Errors of the REST client.

use std::fmt;

use serde_json::{json, Value};
use thiserror::Error;

use super::sanitize::sanitize;
use super::TransportError;
use crate::pycompat::{dumps, str_repr, DumpsOptions};

/// How a server answers input it takes but does not type.
const ACCEPTED: u16 = 202;

/// A non-2xx answer from the server.
#[derive(Clone, PartialEq, Error)]
#[error("hijack request failed (status {status}): {message}")]
pub struct ApiError {
    /// HTTP status of the response.
    pub status: u16,
    /// Decoded JSON body, or `{"raw": <text>}` when it was not JSON.
    pub body: Value,
    /// The server's own message, or a compact rendering of the body.
    pub message: String,
}

impl ApiError {
    pub(super) fn new(status: u16, body: Value) -> Self {
        Self {
            status,
            message: extract_message(&body),
            body,
        }
    }

    /// 400: empty or oversized keys.
    #[must_use]
    pub fn is_bad_request(&self) -> bool {
        self.status == 400
    }

    /// 401: no or invalid credentials.
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    /// 403: not the lease owner, or insufficient privileges.
    #[must_use]
    pub fn is_forbidden(&self) -> bool {
        self.status == 403
    }

    /// 404: unknown worker or session, or an expired hijack.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        self.status == 404
    }

    /// 409: already hijacked, no worker connected, prompt guard unsatisfied.
    #[must_use]
    pub fn is_conflict(&self) -> bool {
        self.status == 409
    }

    /// 429: rate limited.
    #[must_use]
    pub fn is_rate_limited(&self) -> bool {
        self.status == 429
    }
}

/// The body can carry credentials, so `Debug` shows its sanitized form.
impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiError")
            .field("status", &self.status)
            .field("body", &sanitize(&self.body))
            .field("message", &self.message)
            .finish()
    }
}

/// The message a refusal carries.
///
/// The `/api` routes answer `{"detail": msg}` and the bridge REST routes
/// `{"error": msg}`. Any other body is rendered whole, sanitized, since the
/// message ends up in logs.
fn extract_message(body: &Value) -> String {
    ["detail", "error"]
        .iter()
        .find_map(|key| body.get(key)?.as_str())
        .map_or_else(
            || dumps(&sanitize(body), &DumpsOptions::WIRE),
            str::to_owned,
        )
}

/// Why a [`HijackClient`](super::HijackClient) call failed.
#[derive(Debug, Error)]
pub enum ClientError {
    /// An id is not one safe URL path segment. Nothing was sent.
    #[error("invalid {kind}: {}", str_repr(value))]
    InvalidId {
        /// Which id: `worker_id`, `hijack_id` or `session_id`.
        kind: &'static str,
        /// The refused value.
        value: String,
    },
    /// A parameter is out of range or malformed. Nothing was sent.
    #[error("invalid {name}: {reason}")]
    InvalidParameter {
        /// The parameter.
        name: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// The server refused the request.
    #[error(transparent)]
    Api(#[from] ApiError),
    /// The server took the keys but did not type them, as it has an input
    /// policy. Sent again they could be typed twice.
    ///
    /// The `status` of the body is `"approval_required"` for a command held
    /// until somebody approves it, with its `request_id` and `expires_at`, and
    /// `"buffered"` for a line kept until a later send ends it.
    #[error("the keys were not typed: {}", dumps(&sanitize(body), &DumpsOptions::WIRE))]
    NotTyped {
        /// What the server said.
        body: Value,
    },
    /// No usable HTTP response arrived.
    #[error("hijack transport error: {0}")]
    Transport(#[from] TransportError),
}

impl ClientError {
    pub(super) fn parameter(name: &'static str, reason: impl Into<String>) -> Self {
        Self::InvalidParameter {
            name,
            reason: reason.into(),
        }
    }

    /// The server's refusal, when there was one.
    #[must_use]
    pub fn api(&self) -> Option<&ApiError> {
        match self {
            Self::Api(error) => Some(error),
            _ => None,
        }
    }

    /// The HTTP status, when a response arrived.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::NotTyped { .. } => Some(ACCEPTED),
            _ => self.api().map(|error| error.status),
        }
    }

    /// The body half of the reference client's `(ok, body)` pair: what the
    /// server said, or `{"error": <message>}` when it said nothing.
    #[must_use]
    pub fn body(&self) -> Value {
        match self {
            Self::Api(error) => error.body.clone(),
            Self::NotTyped { body } => body.clone(),
            Self::Transport(error) => json!({ "error": error.to_string() }),
            other => json!({ "error": other.to_string() }),
        }
    }
}
