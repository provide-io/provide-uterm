// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Protocol-version negotiation.
//!
//! A worker advertises `{"min", "max", "preferred"}` in its hello; the server
//! intersects that with its own range and picks the highest version both
//! speak, or closes with 1002. When a new version lands, raise
//! [`MAX_PROTOCOL_VERSION`] first and [`PREFERRED_PROTOCOL_VERSION`] last.

use serde_json::{Map, Value};
use thiserror::Error;

use super::coerce::safe_int;

/// Oldest protocol version this build speaks.
pub const MIN_PROTOCOL_VERSION: i64 = 1;
/// Newest protocol version this build speaks.
pub const MAX_PROTOCOL_VERSION: i64 = 1;
/// The version the server actively picks.
pub const PREFERRED_PROTOCOL_VERSION: i64 = 1;
/// The version stamped on outbound frames.
pub const CURRENT_PROTOCOL_VERSION: i64 = PREFERRED_PROTOCOL_VERSION;

/// Close code for a connection of a worker that a later one replaced. It is not
/// to come back: it would displace the other, and that one it, for ever.
pub const WORKER_REPLACED_CLOSE_CODE: u16 = 4409;
/// The reason that goes with it.
pub const WORKER_REPLACED_REASON: &str = "another connection of this worker took over";

/// The two sides have no protocol version in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "protocol_mismatch: client=[{client_min},{client_max}] server=[{MIN_PROTOCOL_VERSION},{MAX_PROTOCOL_VERSION}]"
)]
pub struct ProtocolMismatchError {
    /// Lowest version the client offered.
    pub client_min: i64,
    /// Highest version the client offered.
    pub client_max: i64,
}

/// The highest version both sides speak, if any.
#[must_use]
pub fn negotiate_protocol_version(client_min: i64, client_max: i64) -> Option<i64> {
    let low = client_min.max(MIN_PROTOCOL_VERSION);
    let high = client_max.min(MAX_PROTOCOL_VERSION);
    (low <= high).then_some(high)
}

/// As [`negotiate_protocol_version`], with the failure as an error.
///
/// # Errors
///
/// When the ranges do not overlap.
pub fn negotiate(client_min: i64, client_max: i64) -> Result<i64, ProtocolMismatchError> {
    negotiate_protocol_version(client_min, client_max).ok_or(ProtocolMismatchError {
        client_min,
        client_max,
    })
}

/// The version range a decoded `worker_hello` advertises.
///
/// A `protocol` object wins, then a legacy `protocol_version` integer, then
/// version 1 alone. Anything unusable falls back to those defaults.
#[must_use]
pub fn parse_client_range(hello: &Map<String, Value>) -> (i64, i64) {
    if let Some(Value::Object(range)) = hello.get("protocol") {
        return (
            safe_int(range.get("min"), MIN_PROTOCOL_VERSION, Some(1)),
            safe_int(range.get("max"), MAX_PROTOCOL_VERSION, Some(1)),
        );
    }
    let version = safe_int(hello.get("protocol_version"), 1, None).max(1);
    (version, version)
}

/// Negotiates from a decoded `worker_hello`.
///
/// # Errors
///
/// When the ranges do not overlap.
pub fn negotiate_from_hello(hello: &Map<String, Value>) -> Result<i64, ProtocolMismatchError> {
    let (client_min, client_max) = parse_client_range(hello);
    negotiate(client_min, client_max)
}
