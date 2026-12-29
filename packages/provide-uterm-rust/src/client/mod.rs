// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Consumer libraries for a provide-uterm server.
//!
//! * [`HijackClient`] — the REST client for the hijack and session API.
//! * [`ControlWsClient`] — the inline DLE/STX control-channel WebSocket
//!   client. It only ever emits framed control payloads.
//!
//! The server is untrusted from here: responses and messages are size-bounded,
//! every request has a deadline, and TLS certificates are always verified.
//! [`HijackClient`] sends through an [`HttpTransport`], so a caller can wrap
//! the default one to observe what the library itself hides, such as the raw
//! HTTP status.
//!
//! The MCP tool surface (`provide.uterm.client.mcp_tools`) is not part of this
//! module.

mod control_ws;
mod endpoints;
mod error;
mod hijack;
pub(crate) mod refused;
mod sanitize;
pub(crate) mod secrets;
mod transport;
pub(crate) mod wsconn;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::Duration;

use provide_telemetry::{get_logger, Logger};
use serde_json::Value;

pub use control_ws::{
    encode_logical_frame, ControlWsClient, ControlWsError, DialOptions, LogicalFrameDecoder,
    WsRole, DEFAULT_WS_MESSAGE_BYTES, MAX_WS_MESSAGE_BYTES,
};
pub use endpoints::{
    AcquireOptions, EventsOptions, PreviousSessionUpdate, QuickConnectOptions, SendOptions,
    WatchOptions,
};
pub use error::{ApiError, ClientError};
pub use hijack::{
    HijackClient, HijackClientBuilder, DEFAULT_ENTITY_PREFIX, DEFAULT_RESPONSE_BYTES,
    DEFAULT_TIMEOUT,
};
pub use transport::{HttpRequest, HttpResponse, HttpTransport, ReqwestTransport, TransportError};
pub use wsconn::WsConnectError;

pub use futures_util::future::BoxFuture;
pub use reqwest::{header::HeaderMap, Method, Url};

/// Longest timeout any client call accepts.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(3600);

/// Reports whether `timeout` is positive and at most [`MAX_TIMEOUT`].
pub(crate) fn timeout_in_range(timeout: Duration) -> bool {
    !timeout.is_zero() && timeout <= MAX_TIMEOUT
}

/// Reports whether `value` is one safe URL path segment.
///
/// Ids are interpolated into request paths, so an id such as
/// `../../api/keys` would otherwise reach a different route than the method
/// called. This is a whitelist rather than an escape.
pub(crate) fn is_safe_segment(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// An error and its sources on one line.
pub(crate) fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    std::iter::successors(Some(error), |e| e.source())
        .map(ToString::to_string)
        .fold(Vec::<String>::new(), |mut parts, part| {
            // Wrappers often repeat the message of what they wrap.
            if !parts.iter().any(|seen| seen.contains(&part)) {
                parts.push(part);
            }
            parts
        })
        .join(": ")
}

/// Logs a warning with structured fields.
fn warn(name: &str, message: &str, fields: impl IntoIterator<Item = (&'static str, Value)>) {
    let logger: Logger = get_logger(Some(name));
    let fields: BTreeMap<String, Value> =
        fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    logger.warn_fields(message, &fields);
}
