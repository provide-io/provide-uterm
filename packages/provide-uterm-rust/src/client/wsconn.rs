// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Opening WebSocket connections, shared by the control client and the worker
//! bridge.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName};
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt as _;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::{Response, Uri};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::{
    connect_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream,
};

use super::error_chain;
use super::refused::why_refused;

/// Headers the handshake itself owns.
const RESERVED_HEADERS: [&str; 7] = [
    "connection",
    "host",
    "sec-websocket-accept",
    "sec-websocket-extensions",
    "sec-websocket-key",
    "sec-websocket-version",
    "upgrade",
];

/// A client-side WebSocket over TCP or TLS.
pub(crate) type ClientStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Why a WebSocket could not be opened. Messages never contain the URL.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WsConnectError {
    /// The URL can never be dialed.
    #[error("invalid WebSocket URL: {0}")]
    InvalidUrl(&'static str),
    /// A header the handshake owns was supplied by the caller.
    #[error("header {0} is set by the handshake")]
    ReservedHeader(HeaderName),
    /// The handshake did not finish in time.
    #[error("WebSocket handshake timed out")]
    Timeout,
    /// The server answered with something other than an upgrade.
    #[error("WebSocket handshake refused (status {status})")]
    Refused {
        /// The status of the answer.
        status: u16,
        /// The reason that it gives, fit to be shown, or the status again.
        why: String,
    },
    /// Connecting, TLS or the handshake failed.
    #[error("{0}")]
    Failed(String),
}

impl WsConnectError {
    /// What an answer means that opens no connection.
    pub(crate) fn refused(answer: &Response<Option<Vec<u8>>>) -> Self {
        Self::Refused {
            status: answer.status().as_u16(),
            why: why_refused(answer),
        }
    }
}

/// The TLS client configuration: aws-lc-rs, TLS 1.2+, the platform's trust store.
///
/// The provider is named rather than taken from the process default, which
/// panics when crate features leave it ambiguous.
pub(crate) fn tls_config() -> Result<Arc<ClientConfig>, rustls::Error> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(config)).clone())
}

/// Parses a `ws://` or `wss://` URL.
pub(crate) fn parse_ws_url(url: &str) -> Result<Uri, WsConnectError> {
    // A fragment has no meaning on a WebSocket URL, and `Uri` drops it.
    if url.contains('#') {
        return Err(WsConnectError::InvalidUrl("must not have a fragment"));
    }
    let uri: Uri = url
        .parse()
        .map_err(|_| WsConnectError::InvalidUrl("malformed"))?;
    if !matches!(uri.scheme_str(), Some("ws" | "wss")) {
        return Err(WsConnectError::InvalidUrl("scheme must be ws or wss"));
    }
    if uri.host().is_none_or(str::is_empty) {
        return Err(WsConnectError::InvalidUrl("no host"));
    }
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        // They would be dropped silently; credentials go in a header.
        return Err(WsConnectError::InvalidUrl("must not carry credentials"));
    }
    Ok(uri)
}

/// Opens a WebSocket within `timeout`, bounding inbound messages to
/// `max_message_bytes`.
pub(crate) async fn connect(
    uri: &Uri,
    headers: &HeaderMap,
    timeout: Duration,
    max_message_bytes: usize,
) -> Result<ClientStream, WsConnectError> {
    let mut request = uri
        .into_client_request()
        .map_err(|_| WsConnectError::InvalidUrl("malformed"))?;
    for (name, value) in headers {
        if RESERVED_HEADERS.contains(&name.as_str()) {
            return Err(WsConnectError::ReservedHeader(name.clone()));
        }
        request.headers_mut().insert(name.clone(), value.clone());
    }
    let connector = if uri.scheme_str() == Some("wss") {
        Connector::Rustls(tls_config().map_err(|e| WsConnectError::Failed(error_chain(&e)))?)
    } else {
        Connector::Plain
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(max_message_bytes))
        .max_frame_size(Some(max_message_bytes));
    let dial = connect_async_tls_with_config(request, Some(config), true, Some(connector));
    match tokio::time::timeout(timeout, dial).await {
        Err(_) => Err(WsConnectError::Timeout),
        Ok(Ok((stream, _))) => Ok(stream),
        Ok(Err(WsError::Http(response))) => Err(WsConnectError::refused(&response)),
        Ok(Err(error)) => Err(WsConnectError::Failed(error_chain(&error))),
    }
}
