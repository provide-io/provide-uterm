// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Lets a plain telnet or SSH client use a remote terminal: each connection is
//! bridged to its own WebSocket on a terminal server.
//!
//! - [`TelnetWsGateway`] negotiates the client's terminal type and environment,
//!   takes telnet out of its input, and gives its output telnet line ends.
//! - [`SshWsGateway`] authenticates by public key where a resolver knows the
//!   keys, and tells the upstream who connected.
//!
//! Both reconnect a WebSocket that drops, resume the session with the token the
//! upstream issued, and follow same-origin redirects. Every client is untrusted:
//! connections, sessions, credentials, buffers and waits are all bounded, see
//! [`GatewayLimits`].
//!
//! A gateway that cannot tell its clients apart (telnet always, SSH unless it
//! requires a known key) only listens on loopback unless told otherwise.

mod ask;
mod control;
mod dial;
mod doorway;
mod host_key;
mod iac;
mod key_files;
mod limits;
mod login;
mod pump;
mod server_client;
mod ssh;
mod telnet;
mod token_file;
mod visit;

use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use provide_telemetry::get_logger;
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::client::wsconn::parse_ws_url;
use crate::colors::ColorMode;
use crate::transports::ws_tls::client_config;

pub use crate::client::wsconn::WsConnectError;
pub(crate) use ask::Server;
pub use ask::ServerAddressError;
pub use control::{apply_redirect, ResumeToken, TextEncoding, UpstreamDecoder, UpstreamEvent};
pub use host_key::{HostKey, HostKeyError};
pub use iac::{derive_colormode, strip_iac, IacNegotiator, IacOutput, MAX_SUBNEGOTIATION_BYTES};
pub use key_files::{GatewayKeys, KeyFileError, HOST_KEY_FILE, PASS_KEY_FILE};
pub use limits::{is_loopback_bind_host, ConnectionLimiter, ConnectionSlot, GatewayLimits};
pub use login::SshGateway;
pub use server_client::GatewayServerError;
pub use ssh::{SshGatewayOptions, SshWsGateway};
pub use telnet::{TelnetGatewayOptions, TelnetWsGateway};
pub use token_file::{parse_token_record, TokenFile};

const LOGGER: &str = "uterm.gateway";

const MAX_RECONNECTS_LIMIT: u32 = 10_000;
const MAX_REDIRECTS_LIMIT: u32 = 100;
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60 * 60);
/// Accept failures in a row before the listener is given up. A shortage of file
/// descriptors passes; a broken listener does not.
const MAX_ACCEPT_FAILURES: u32 = 50;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Why a gateway cannot be set up or go on.
#[derive(Debug, Error)]
pub enum GatewayError {
    /// The upstream URL can never be dialed.
    #[error(transparent)]
    Upstream(#[from] WsConnectError),
    /// An option out of range.
    #[error("invalid {name}: {reason}")]
    InvalidOption {
        /// The option.
        name: &'static str,
        /// What it must be.
        reason: String,
    },
    /// The listener would be open to the network with nobody authenticated.
    #[error(
        "refusing to start an unauthenticated {protocol} gateway on a non-loopback bind address; \
         set allow_unauthenticated only when this listener is protected by another access-control layer"
    )]
    Unauthenticated {
        /// `telnet` or `SSH`.
        protocol: &'static str,
    },
    /// No host key.
    #[error(transparent)]
    HostKey(#[from] HostKeyError),
    /// The address cannot be listened on.
    #[error("cannot listen on {host} port {port}: {source}")]
    Bind {
        /// The address.
        host: String,
        /// The port.
        port: u16,
        /// What went wrong.
        source: io::Error,
    },
    /// The listener stopped taking connections.
    #[error("cannot accept connections: {0}")]
    Accept(#[source] io::Error),
}

impl GatewayError {
    fn invalid(name: &'static str, reason: impl Into<String>) -> Self {
        Self::InvalidOption {
            name,
            reason: reason.into(),
        }
    }
}

/// How a gateway treats its upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamOptions {
    /// The palette output is reduced to.
    pub color_mode: ColorMode,
    /// What the text the upstream sends means.
    pub text_encoding: TextEncoding,
    /// Reconnects of one session before it is given up. A redirect resets the
    /// count.
    pub max_reconnects: u32,
    /// The wait before each reconnect.
    pub reconnect_delay: Duration,
    /// Redirects one session follows.
    pub max_redirects: u32,
    /// Whether to tell the upstream that redirects are followed. For an
    /// upstream that does not expect to be told anything.
    pub advertise_redirect: bool,
    /// PEM certificates to trust for `wss://` besides the platform's own.
    pub extra_roots_pem: Vec<u8>,
}

impl Default for UpstreamOptions {
    fn default() -> Self {
        Self {
            color_mode: ColorMode::Passthrough,
            text_encoding: TextEncoding::Latin1,
            max_reconnects: 12,
            reconnect_delay: Duration::from_secs(3),
            max_redirects: 5,
            advertise_redirect: true,
            extra_roots_pem: Vec::new(),
        }
    }
}

impl UpstreamOptions {
    fn validate(&self, url: &str) -> Result<(), GatewayError> {
        parse_ws_url(url)?;
        if !self.extra_roots_pem.is_empty() {
            client_config(&self.extra_roots_pem)
                .map_err(|error| GatewayError::invalid("extra_roots_pem", error.to_string()))?;
        }
        for (name, value, max) in [
            ("max_reconnects", self.max_reconnects, MAX_RECONNECTS_LIMIT),
            ("max_redirects", self.max_redirects, MAX_REDIRECTS_LIMIT),
        ] {
            if value > max {
                return Err(GatewayError::invalid(
                    name,
                    format!("must be at most {max}"),
                ));
            }
        }
        if self.reconnect_delay > MAX_RECONNECT_DELAY {
            return Err(GatewayError::invalid(
                "reconnect_delay",
                format!("must be at most {}s", MAX_RECONNECT_DELAY.as_secs()),
            ));
        }
        Ok(())
    }
}

/// Listens on `host`, which must be loopback for a gateway that is not `open` to
/// the network.
async fn bind(
    protocol: &'static str,
    host: &str,
    port: u16,
    open: bool,
) -> Result<TcpListener, GatewayError> {
    let refused = || GatewayError::Unauthenticated { protocol };
    if !open && !is_loopback_bind_host(host) {
        return Err(refused());
    }
    let host = host.trim().trim_matches(['[', ']']);
    let failed = |source| GatewayError::Bind {
        host: host.to_owned(),
        port,
        source,
    };
    let listener = TcpListener::bind((host, port)).await.map_err(failed)?;
    let address = listener.local_addr().map_err(failed)?;
    // "localhost" is whatever the resolver says it is.
    if !open && !address.ip().to_canonical().is_loopback() {
        return Err(refused());
    }
    get_logger(Some(LOGGER)).info(&format!("{protocol} gateway listening on {address}"));
    Ok(listener)
}

/// Runs `handle` for each connection that is given a slot, until `shutdown`.
/// Ending ends every connection.
async fn serve<S, F, Fut>(
    listener: TcpListener,
    admit: impl Fn(IpAddr) -> Option<S>,
    shutdown: impl Future<Output = ()>,
    handle: F,
) -> Result<(), GatewayError>
where
    F: Fn(TcpStream, S) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let log = get_logger(Some(LOGGER));
    let mut connections = JoinSet::new();
    let mut failures = 0;
    tokio::pin!(shutdown);
    loop {
        let accepted = tokio::select! {
            biased;
            () = &mut shutdown => return Ok(()),
            Some(_) = connections.join_next() => continue,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, peer)) => {
                failures = 0;
                let Some(slot) = admit(peer.ip()) else {
                    log.warn(&format!("gateway_connection refused, too many: {peer}"));
                    continue;
                };
                // Keystrokes must not wait for more. Fails on a dead socket only.
                let _ = stream.set_nodelay(true);
                connections.spawn(handle(stream, slot));
            }
            Err(error) => {
                failures += 1;
                if failures >= MAX_ACCEPT_FAILURES {
                    return Err(GatewayError::Accept(error));
                }
                log.warn(&format!("gateway_accept failed: {error}"));
                tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
            }
        }
    }
}
