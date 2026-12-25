// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sessions over telnet and WebSocket.

use std::sync::Arc;
use std::time::Duration;

use super::{Options, SendEncoding, TransportSession};
use crate::defaults::WS_OPEN_TIMEOUT;
use crate::emulator::{Encoding, InvalidSize};
use crate::transports::{
    ConnectOptions, ConnectionTransport, TelnetTransport, TransportError, WebSocketTransport,
    WsOptions, DEFAULT_COLS, DEFAULT_CONNECT_TIMEOUT, DEFAULT_ROWS, DEFAULT_TERM,
};

/// Configuration of a telnet session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetOptions {
    /// Screen width, also told to the server.
    pub cols: u16,
    /// Screen height, also told to the server.
    pub rows: u16,
    /// Terminal type told to the server.
    pub term: String,
    /// Bounds the opening.
    pub connect_timeout: Duration,
    /// See [`Options::receive_encoding`].
    pub receive_encoding: Encoding,
    /// See [`Options::control_frames`].
    pub control_frames: bool,
}

impl Default for TelnetOptions {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            term: DEFAULT_TERM.to_owned(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            receive_encoding: Encoding::default(),
            control_frames: false,
        }
    }
}

impl TelnetOptions {
    pub(super) fn connect_options(&self) -> ConnectOptions {
        ConnectOptions {
            cols: self.cols,
            rows: self.rows,
            term: self.term.clone(),
            timeout: self.connect_timeout,
            ..ConnectOptions::default()
        }
    }
}

/// Configuration of a WebSocket session.
#[derive(Debug, Clone)]
pub struct WsSessionOptions {
    /// Screen width.
    pub cols: u16,
    /// Screen height.
    pub rows: u16,
    /// Bounds the opening.
    pub open_timeout: Duration,
    /// Origin, headers, how text frames become bytes, and so on. Its `url` is
    /// replaced by the one the session is made with.
    pub ws: WsOptions,
    /// See [`Options::receive_encoding`].
    pub receive_encoding: Encoding,
    /// See [`Options::control_frames`].
    pub control_frames: bool,
}

impl Default for WsSessionOptions {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            open_timeout: Duration::from_secs_f64(WS_OPEN_TIMEOUT),
            ws: WsOptions::default(),
            receive_encoding: Encoding::default(),
            control_frames: false,
        }
    }
}

impl WsSessionOptions {
    pub(super) fn connect_options(&self, url: &str) -> ConnectOptions {
        ConnectOptions {
            cols: self.cols,
            rows: self.rows,
            timeout: self.open_timeout,
            ws: WsOptions {
                url: Some(url.to_owned()),
                ..self.ws.clone()
            },
            ..ConnectOptions::default()
        }
    }
}

/// A session whose hook opens `transport` at a fixed target.
pub(super) fn dialing(
    transport: Arc<dyn ConnectionTransport>,
    host: &str,
    port: u16,
    connect: ConnectOptions,
    options: Options,
) -> Result<TransportSession, InvalidSize> {
    let dialed = Arc::clone(&transport);
    let target = Arc::new((host.to_owned(), connect));
    let hook = Box::new(move || {
        let (transport, target) = (Arc::clone(&dialed), Arc::clone(&target));
        Box::pin(async move { transport.connect(&target.0, port, &target.1).await }) as _
    });
    TransportSession::new(transport, hook, options)
}

/// A telnet session, not yet connected. It sends CP437, as a BBS expects.
///
/// # Errors
///
/// [`InvalidSize`] if the screen size is out of range.
pub fn new_telnet_session(
    host: &str,
    port: u16,
    options: &TelnetOptions,
) -> Result<TransportSession, InvalidSize> {
    dialing(
        Arc::new(TelnetTransport::new()),
        host,
        port,
        options.connect_options(),
        Options {
            cols: options.cols,
            rows: options.rows,
            send_encoding: SendEncoding::Cp437,
            receive_encoding: options.receive_encoding,
            control_frames: options.control_frames,
        },
    )
}

/// A connected telnet session.
///
/// # Errors
///
/// An invalid option, or a connection that fails or times out.
pub async fn connect_telnet(
    host: &str,
    port: u16,
    options: &TelnetOptions,
) -> Result<TransportSession, TransportError> {
    connected(new_telnet_session(host, port, options)).await
}

/// A WebSocket session with `url`, not yet connected. It sends UTF-8.
///
/// # Errors
///
/// [`InvalidSize`] if the screen size is out of range.
pub fn new_ws_session(
    url: &str,
    options: &WsSessionOptions,
) -> Result<TransportSession, InvalidSize> {
    dialing(
        Arc::new(WebSocketTransport::new()),
        "",
        0,
        options.connect_options(url),
        Options {
            cols: options.cols,
            rows: options.rows,
            send_encoding: SendEncoding::Utf8,
            receive_encoding: options.receive_encoding,
            control_frames: options.control_frames,
        },
    )
}

/// A connected WebSocket session with `url`.
///
/// # Errors
///
/// An invalid option, or a connection that fails or times out.
pub async fn connect_ws(
    url: &str,
    options: &WsSessionOptions,
) -> Result<TransportSession, TransportError> {
    connected(new_ws_session(url, options)).await
}

async fn connected(
    session: Result<TransportSession, InvalidSize>,
) -> Result<TransportSession, TransportError> {
    let session = session.map_err(|error| TransportError::InvalidParameter {
        name: "cols, rows",
        reason: error.to_string(),
    })?;
    session.connect().await?;
    Ok(session)
}
