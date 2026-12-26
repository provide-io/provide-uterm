// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The telnet gateway.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use provide_telemetry::get_logger;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

use super::control::append_colormode;
use super::iac::IacNegotiator;
use super::pump::{Bytestream, Protocol, Session, READ_BYTES};
use super::token_file::TokenFile;
use super::{bind, serve, ConnectionLimiter, GatewayError, GatewayLimits, UpstreamOptions, LOGGER};

const MAX_NEGOTIATE_TIMEOUT: Duration = Duration::from_secs(60);
/// Input kept from the negotiation window; more of it ends the window.
const MAX_EARLY_INPUT_BYTES: usize = 64 * 1024;

/// How a [`TelnetWsGateway`] behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetGatewayOptions {
    /// How the upstream is treated.
    pub upstream: UpstreamOptions,
    /// What clients may use.
    pub limits: GatewayLimits,
    /// Asks the client for its terminal type and environment, and tells the
    /// upstream the palette they imply as `?colormode=`.
    pub iac_negotiate: bool,
    /// How long the upstream connection waits for the client's answers.
    pub iac_negotiate_timeout: Duration,
    /// Permits an address other than loopback. Telnet has neither encryption
    /// nor authentication.
    pub allow_unauthenticated: bool,
    /// Keeps the resume token across restarts. One file is one session: clients
    /// that share it contend for it.
    pub token_file: Option<PathBuf>,
}

impl Default for TelnetGatewayOptions {
    fn default() -> Self {
        Self {
            upstream: UpstreamOptions::default(),
            limits: GatewayLimits::default(),
            iac_negotiate: true,
            iac_negotiate_timeout: Duration::from_millis(400),
            allow_unauthenticated: false,
            token_file: None,
        }
    }
}

/// A telnet listener whose every connection is a session on a terminal server.
#[derive(Debug, Clone)]
pub struct TelnetWsGateway {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    url: String,
    options: TelnetGatewayOptions,
}

impl TelnetWsGateway {
    /// A gateway to the `ws://` or `wss://` URL of a terminal.
    ///
    /// # Errors
    ///
    /// When the URL or an option is invalid.
    pub fn new(url: &str, options: TelnetGatewayOptions) -> Result<Self, GatewayError> {
        options.upstream.validate(url)?;
        options.limits.validate()?;
        if options.iac_negotiate_timeout > MAX_NEGOTIATE_TIMEOUT {
            return Err(GatewayError::invalid(
                "iac_negotiate_timeout",
                format!("must be at most {}s", MAX_NEGOTIATE_TIMEOUT.as_secs()),
            ));
        }
        Ok(Self {
            shared: Arc::new(Shared {
                url: url.to_owned(),
                options,
            }),
        })
    }

    /// Listens on `host` and `port`; port 0 picks a free one.
    ///
    /// # Errors
    ///
    /// When `host` is not loopback and
    /// [`allow_unauthenticated`](TelnetGatewayOptions::allow_unauthenticated) is
    /// not set, or the address cannot be listened on.
    pub async fn start(&self, host: &str, port: u16) -> Result<TcpListener, GatewayError> {
        let open = self.shared.options.allow_unauthenticated;
        bind("telnet", host, port, open).await
    }

    /// Serves connections until `shutdown` completes, which ends them all.
    ///
    /// # Errors
    ///
    /// When the listener keeps failing.
    pub async fn serve(
        &self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), GatewayError> {
        let limiter = ConnectionLimiter::of(&self.shared.options.limits);
        serve(
            listener,
            |ip| limiter.admit(ip),
            shutdown,
            |stream, slot| {
                let shared = Arc::clone(&self.shared);
                async move {
                    let _slot = slot;
                    shared.handle(stream).await;
                }
            },
        )
        .await
    }
}

impl Shared {
    async fn handle(self: Arc<Self>, mut stream: TcpStream) {
        let options = &self.options;
        let mut negotiator = IacNegotiator::passive();
        let mut early = Vec::new();
        if options.iac_negotiate {
            negotiator = IacNegotiator::new();
            if !self
                .negotiate(&mut stream, &mut negotiator, &mut early)
                .await
            {
                return;
            }
        }
        let mode = negotiator.derived_colormode();
        if let Some(mode) = mode {
            get_logger(Some(LOGGER)).debug(&format!("telnet_colormode negotiated {mode:?}"));
        }
        let url = append_colormode(&self.url, mode);
        let (reader, writer) = stream.into_split();
        Session::new(
            Bytestream(reader),
            Bytestream(writer),
            Protocol::Telnet(negotiator),
            &options.upstream,
            &options.limits,
        )
        .with_early_input(early)
        .run(&url, options.token_file.as_deref().map(TokenFile::new))
        .await;
    }

    /// Asks the client about itself, for a limited time. What it types
    /// meanwhile is kept in `early`. `false` when it cannot be talked to.
    async fn negotiate(
        &self,
        stream: &mut TcpStream,
        negotiator: &mut IacNegotiator,
        early: &mut Vec<u8>,
    ) -> bool {
        let deadline = Instant::now() + self.options.iac_negotiate_timeout;
        let write_timeout = self.options.limits.write_timeout;
        let mut reply = negotiator.start_bytes();
        let mut buffer = [0; READ_BYTES];
        loop {
            let write = tokio::time::timeout(write_timeout, stream.write_all(&reply)).await;
            if !matches!(write, Ok(Ok(()))) {
                return false;
            }
            if negotiator.done() || early.len() >= MAX_EARLY_INPUT_BYTES {
                return true;
            }
            let read = tokio::time::timeout_at(deadline, stream.read(&mut buffer)).await;
            let data = match read {
                Err(_) => return true,
                Ok(Ok(n)) if n > 0 => buffer.get(..n).unwrap_or_default(),
                Ok(_) => return false,
            };
            let fed = negotiator.feed(data);
            early.extend_from_slice(&fed.cleaned);
            reply = fed.reply;
        }
    }
}
