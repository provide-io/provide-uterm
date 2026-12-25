// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Upstreams over a connection transport, and over scripted telnet.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::memory::Wire;
use super::{
    lock, BoxError, DefaultTelnetPolicy, EmbedError, TelnetPolicy, UpstreamPipe, WireEventKind,
};
use crate::transports::{
    escape_iac, parse_telnet_buffer, ConnectOptions, ConnectionTransport, TelnetEvent,
    TransportError,
};

/// The largest unit read from a transport.
const READ_BYTES: usize = 8192;
/// How long one read waits; an idle connection is read again.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest telnet sequence [`ScriptedTelnetUpstream`] waits for the end of.
pub const MAX_CARRY_BYTES: usize = 8192;

/// A pipe over any [`ConnectionTransport`].
pub struct ConnectionTransportUpstream {
    transport: Arc<dyn ConnectionTransport>,
    host: String,
    port: u16,
    options: ConnectOptions,
    open: AtomicBool,
}

impl fmt::Debug for ConnectionTransportUpstream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionTransportUpstream")
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl ConnectionTransportUpstream {
    /// A pipe that will connect `transport` to `host:port`.
    pub fn new(
        transport: Arc<dyn ConnectionTransport>,
        host: impl Into<String>,
        port: u16,
        options: ConnectOptions,
    ) -> Self {
        Self {
            transport,
            host: host.into(),
            port,
            options,
            open: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl UpstreamPipe for ConnectionTransportUpstream {
    fn is_connected(&self) -> bool {
        self.open.load(Ordering::Acquire) && self.transport.is_connected()
    }

    async fn connect(&self) -> Result<(), BoxError> {
        self.transport
            .connect(&self.host, self.port, &self.options)
            .await?;
        self.open.store(true, Ordering::Release);
        Ok(())
    }

    async fn disconnect(&self) -> Result<(), BoxError> {
        self.open.store(false, Ordering::Release);
        Ok(self.transport.disconnect().await?)
    }

    async fn send(&self, data: &[u8]) -> Result<(), BoxError> {
        Ok(self.transport.send(data).await?)
    }

    async fn receive(&self) -> Result<Vec<u8>, BoxError> {
        loop {
            match self.transport.receive(READ_BYTES, READ_TIMEOUT).await {
                Ok(data) if !data.is_empty() => return Ok(data),
                // Nothing for a while is not the end.
                Ok(_) if self.is_connected() => tokio::task::yield_now().await,
                Ok(_) | Err(TransportError::Closed(_) | TransportError::NotConnected) => {
                    self.open.store(false, Ordering::Release);
                    return Ok(Vec::new());
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}

type WireHook = Arc<dyn Fn(WireEventKind, &[u8], &str) + Send + Sync>;

/// Telnet without a network: the host plays the remote end, and the policy
/// answers its negotiation. It opens once.
pub struct ScriptedTelnetUpstream {
    policy: Arc<dyn TelnetPolicy>,
    hook: Mutex<Option<WireHook>>,
    wire: Wire,
    carry: Mutex<Vec<u8>>,
}

impl fmt::Debug for ScriptedTelnetUpstream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptedTelnetUpstream")
            .field("wire", &self.wire)
            .finish_non_exhaustive()
    }
}

impl Default for ScriptedTelnetUpstream {
    fn default() -> Self {
        Self::new(Arc::new(DefaultTelnetPolicy::default()))
    }
}

impl ScriptedTelnetUpstream {
    /// A pipe that answers as `policy` says.
    pub fn new(policy: Arc<dyn TelnetPolicy>) -> Self {
        Self {
            policy,
            hook: Mutex::default(),
            wire: Wire::default(),
            carry: Mutex::default(),
        }
    }

    /// Calls `hook`, in place of an earlier one, with all negotiation: the
    /// three bytes of an option command (`neg`), or the body of a
    /// subnegotiation without its option (`sb`).
    pub fn set_wire_hook(&self, hook: impl Fn(WireEventKind, &[u8], &str) + Send + Sync + 'static) {
        *lock(&self.hook) = Some(Arc::new(hook));
    }

    /// Everything written to the wire so far, answers included.
    #[must_use]
    pub fn sent_wire(&self) -> Vec<Vec<u8>> {
        self.wire.sent()
    }

    /// Has the remote end write raw bytes.
    ///
    /// # Errors
    /// [`EmbedError::NotConnected`] once it is closed, or
    /// [`EmbedError::LimitReached`] when nobody receives.
    pub fn push_wire(&self, data: &[u8]) -> Result<(), EmbedError> {
        self.wire.push(data)
    }

    /// Takes the complete part of the wire: its payload and its negotiation.
    fn parse(&self, chunk: &[u8]) -> Result<(Vec<u8>, Vec<TelnetEvent>), EmbedError> {
        let mut carry = lock(&self.carry);
        carry.extend(chunk);
        let parsed = parse_telnet_buffer(&carry, false);
        carry.drain(..parsed.consumed);
        let size = carry.len();
        if size > MAX_CARRY_BYTES {
            carry.clear();
            return Err(EmbedError::PayloadTooLarge {
                size,
                limit: MAX_CARRY_BYTES,
            });
        }
        Ok((parsed.payload, parsed.events))
    }

    fn negotiate(&self, event: &TelnetEvent) -> Result<(), EmbedError> {
        let hook = lock(&self.hook).clone();
        let tell = |kind, data: &[u8], detail| {
            if let Some(hook) = &hook {
                hook(kind, data, detail);
            }
        };
        let answer = match event {
            TelnetEvent::Negotiate { command, option } => {
                tell(WireEventKind::Iac, &command.sequence(*option), "neg");
                self.policy.on_option(command.as_byte(), *option)
            }
            TelnetEvent::Subnegotiation(content) => {
                let (option, body) = content.split_first().unwrap_or((&0, &[]));
                tell(WireEventKind::Negotiation, body, "sb");
                self.policy.on_subnegotiation(*option, body)
            }
        };
        if answer.is_empty() || !self.wire.is_connected() {
            return Ok(());
        }
        self.wire.send(answer)
    }
}

#[async_trait]
impl UpstreamPipe for ScriptedTelnetUpstream {
    fn is_connected(&self) -> bool {
        self.wire.is_connected()
    }

    async fn connect(&self) -> Result<(), BoxError> {
        Ok(self.wire.connect()?)
    }

    async fn disconnect(&self) -> Result<(), BoxError> {
        self.wire.close();
        Ok(())
    }

    async fn send(&self, data: &[u8]) -> Result<(), BoxError> {
        Ok(self.wire.send(escape_iac(data))?)
    }

    async fn receive(&self) -> Result<Vec<u8>, BoxError> {
        while let Some(chunk) = self.wire.receive().await {
            let (payload, events) = self.parse(&chunk)?;
            for event in &events {
                self.negotiate(event)?;
            }
            if !payload.is_empty() {
                return Ok(payload);
            }
        }
        Ok(Vec::new())
    }
}
