// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Client transports: telnet, WebSocket and SSH behind one interface.
//!
//! Port of the Go package `transports` (itself a port of
//! `provide.uterm.transports`), plus the WebSocket stream adapters of the
//! Python `transports/websocket.py`.
//!
//! Every transport implements [`ConnectionTransport`], reports the end of its
//! connection as a [`TransportClosedError`] saying which side ended it, and
//! treats its peer as untrusted: buffers, message sizes and every wait on the
//! network are bounded.
//!
//! Operations take `&self`, so one task can send while another receives.
//! Cancellation is by dropping the future; a dropped `receive` never loses
//! bytes already taken off the connection.

mod chaos;
mod close;
mod error;
mod known_hosts;
mod listen;
mod net;
mod options;
mod reconnect;
mod ssh;
mod stream;
mod telnet;
mod telnet_negotiate;
mod telnet_parse;
mod utf8;
mod websocket;
pub(crate) mod ws_tls;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

pub use chaos::{ChaosConfig, ChaosTransport};
pub use close::{
    close_from_io_error, close_from_ws_frames, CloseInitiator, TransportClose,
    TransportClosedError, WsCloseFrame,
};
pub use error::{BoxError, RetryPhase, TransportError};
pub use known_hosts::KnownHosts;
pub(crate) use listen::listen;
pub use options::{
    BinaryEncoding, ConnectOptions, SshKeyAuth, SshOptions, TextEncoding, WsOptions, DEFAULT_COLS,
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_ROWS, DEFAULT_TERM,
    DEFAULT_WRITE_TIMEOUT, MAX_MESSAGE_BYTES_LIMIT, MAX_PRIVATE_KEYS, MAX_TIMEOUT,
};
pub use reconnect::{
    ReconnectHook, ReconnectPolicy, ReconnectingOptions, ReconnectingTransport, RetryableFn,
    SleepFn, TransportFactory, MAX_RETRIES_LIMIT,
};
pub(crate) use ssh::load_key as load_ssh_key;
pub use ssh::SshTransport;
pub use stream::{TextSink, TextSource, WebSocketStreamReader, WebSocketStreamWriter};
pub use stream::{MAX_PENDING_WRITE_BYTES, MAX_READ_BYTES};
pub use telnet::{TelnetTransport, MAX_RX_BUF_BYTES, MAX_TX_BACKLOG_BYTES};
pub use telnet_negotiate::TelnetNegotiator;
pub use telnet_parse::{
    build_do, build_dont, build_will, build_wont, escape_iac, parse_telnet_buffer, ParsedTelnet,
    TelnetCommand, TelnetEvent, TELNET_BINARY, TELNET_DO, TELNET_DONT, TELNET_ECHO, TELNET_IAC,
    TELNET_NAWS, TELNET_SB, TELNET_SE, TELNET_SGA, TELNET_TTYPE, TELNET_WILL, TELNET_WONT,
};
pub use utf8::Utf8Decoder;
pub use websocket::WebSocketTransport;

/// The boxed future every [`ConnectionTransport`] operation returns, so the
/// trait stays usable as `dyn ConnectionTransport`.
pub type TransportFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, TransportError>> + Send + 'a>>;

/// The interface every concrete transport and wrapper implements, so callers
/// can interchange them.
pub trait ConnectionTransport: Send + Sync {
    /// Establishes a connection to `host:port`, replacing any existing one.
    ///
    /// # Errors
    /// An invalid option, or a connection that fails or times out.
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()>;

    /// Closes the connection. Idempotent.
    ///
    /// # Errors
    /// The concrete transports never fail; a wrapper passes on its inner
    /// transport's error.
    fn disconnect(&self) -> TransportFuture<'_, ()>;

    /// Sends raw bytes with protocol-appropriate encoding and escaping.
    ///
    /// # Errors
    /// [`TransportError::NotConnected`], or [`TransportError::Closed`] once
    /// the connection has ended.
    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()>;

    /// Reads up to `max_bytes`, waiting at most `timeout`. A timeout yields an
    /// empty vector and leaves the connection open.
    ///
    /// # Errors
    /// [`TransportError::InvalidParameter`] for a zero `max_bytes`,
    /// [`TransportError::NotConnected`], or [`TransportError::Closed`] once
    /// the connection has ended.
    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>>;

    /// Whether the connection is currently active.
    fn is_connected(&self) -> bool;
}
