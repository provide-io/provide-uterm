// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The vocabulary of an embedded session: its phases, what an interceptor may
//! decide, who its clients are, and what it asks of an upstream.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;

use super::{BoxError, EmbedError};
use crate::transports::{
    escape_iac, TELNET_DO, TELNET_DONT, TELNET_IAC, TELNET_NAWS, TELNET_SB, TELNET_SE,
    TELNET_TTYPE, TELNET_WILL, TELNET_WONT,
};

/// Units queued for a client that does not say otherwise.
pub const DEFAULT_QUEUE_CAPACITY: usize = 64;
/// The most units a client may ask to have queued.
pub const MAX_QUEUE_CAPACITY: usize = 65_536;
/// The longest session or client id.
pub const MAX_ID_BYTES: usize = 256;

/// RFC 1091: a terminal-type subnegotiation asking for the type.
const TTYPE_SEND: u8 = 1;
/// RFC 1091: a terminal-type subnegotiation giving it.
const TTYPE_IS: u8 = 0;

/// The phase a session is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionLifecycle {
    /// Nothing has been connected yet.
    Created,
    /// An upstream is being connected.
    Connecting,
    /// The host has finished negotiating with the upstream.
    Negotiated,
    /// The upstream is live.
    Connected,
    /// The upstream ended or failed.
    UpstreamLost,
    /// The upstream is being replaced.
    Reconnecting,
    /// A client was attached. Reported to observers, with the client's id; a
    /// session is never in this phase.
    ClientAttached,
    /// The session is closed.
    Shutdown,
}

/// What a client's full queue does with the next unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BackpressurePolicy {
    /// Makes room by dropping the oldest unit.
    #[default]
    DropOldest,
    /// Drops the unit.
    DropNewest,
    /// Detaches the client.
    Disconnect,
}

/// Which way a unit travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteDirection {
    /// From the upstream to the host and its clients.
    UpstreamToApp,
    /// From a client, or the host, to the upstream.
    ClientToUpstream,
}

/// What a wire event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WireEventKind {
    /// A telnet option command.
    Iac,
    /// A telnet subnegotiation.
    Negotiation,
    /// Anything else the host wants to tell.
    Diagnostic,
}

/// What an interceptor does with a unit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum InterceptResult {
    /// Lets it through.
    #[default]
    Pass,
    /// Lets these bytes through in its place.
    Replace(Vec<u8>),
    /// Drops it.
    Consume,
    /// Keeps it until [`flush_deferred`](super::Session::flush_deferred). A
    /// unit deferred again while it is being flushed is dropped.
    Defer,
    /// Intercepts these bytes in its place, as if they had come instead.
    Inject(Vec<u8>),
}

/// Who a client is and how it is served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientMetadata {
    /// Its id, unique in the session and not empty.
    pub client_id: String,
    /// What a [`ClientFilter`] selects by.
    pub tags: BTreeSet<String>,
    /// Anything else the host wants to remember.
    pub attributes: BTreeMap<String, String>,
    /// What a full queue does.
    pub backpressure: BackpressurePolicy,
    /// Units its queue holds; zero counts as one, and the most is
    /// [`MAX_QUEUE_CAPACITY`].
    pub queue_capacity: usize,
}

impl ClientMetadata {
    /// A client without tags, with the default queue.
    pub fn new(client_id: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            tags: BTreeSet::new(),
            attributes: BTreeMap::new(),
            backpressure: BackpressurePolicy::default(),
            queue_capacity: DEFAULT_QUEUE_CAPACITY,
        }
    }

    pub(super) fn validate(&self) -> Result<(), EmbedError> {
        validate_id("client_id", &self.client_id)?;
        if self.queue_capacity > MAX_QUEUE_CAPACITY {
            return Err(EmbedError::InvalidOption {
                name: "queue_capacity",
                reason: format!("must be at most {MAX_QUEUE_CAPACITY}"),
            });
        }
        Ok(())
    }
}

pub(super) fn validate_id(name: &'static str, id: &str) -> Result<(), EmbedError> {
    if (1..=MAX_ID_BYTES).contains(&id.len()) {
        return Ok(());
    }
    Err(EmbedError::InvalidOption {
        name,
        reason: format!("must be 1 to {MAX_ID_BYTES} bytes long"),
    })
}

/// A host's own test of a client.
pub type ClientPredicate = Arc<dyn Fn(&ClientMetadata) -> bool + Send + Sync>;

/// Selects clients. The default selects all of them.
#[derive(Clone, Default)]
pub struct ClientFilter {
    /// Only clients with one of these tags; empty asks for none.
    pub require_any_tag: Vec<String>,
    /// No client with any of these tags.
    pub exclude_tags: Vec<String>,
    /// Only clients this returns true for.
    pub predicate: Option<ClientPredicate>,
}

impl ClientFilter {
    /// Whether the client is selected.
    #[must_use]
    pub fn matches(&self, client: &ClientMetadata) -> bool {
        let has = |tag: &String| client.tags.contains(tag);
        !self.exclude_tags.iter().any(has)
            && (self.require_any_tag.is_empty() || self.require_any_tag.iter().any(has))
            && self.predicate.as_ref().is_none_or(|test| test(client))
    }
}

impl fmt::Debug for ClientFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientFilter")
            .field("require_any_tag", &self.require_any_tag)
            .field("exclude_tags", &self.exclude_tags)
            .field("predicate", &self.predicate.is_some())
            .finish()
    }
}

/// The remote end of a session.
#[async_trait]
pub trait UpstreamPipe: Send + Sync {
    /// Whether it can be sent to.
    fn is_connected(&self) -> bool;

    /// Opens it.
    ///
    /// # Errors
    /// Whatever keeps it from opening.
    async fn connect(&self) -> Result<(), BoxError>;

    /// Closes it. Idempotent.
    ///
    /// # Errors
    /// Whatever goes wrong; the session goes on without it all the same.
    async fn disconnect(&self) -> Result<(), BoxError>;

    /// Sends one unit.
    ///
    /// # Errors
    /// Whatever keeps it from being sent.
    async fn send(&self, data: &[u8]) -> Result<(), BoxError>;

    /// Waits for the next unit. An empty one means that the upstream has
    /// ended. The session abandons this call when the upstream is replaced or
    /// closed, so dropping its future must be safe.
    ///
    /// # Errors
    /// Whatever ended the upstream other than its end.
    async fn receive(&self) -> Result<Vec<u8>, BoxError>;
}

/// What to answer to telnet option negotiation.
pub trait TelnetPolicy: Send + Sync {
    /// The terminal type to report.
    fn terminal_type(&self) -> &str;

    /// The window size to report, columns first.
    fn window_size(&self) -> (u16, u16);

    /// The answer to `IAC command option`; empty for none.
    fn on_option(&self, command: u8, option: u8) -> Vec<u8>;

    /// The answer to a subnegotiation of `option`; empty for none.
    fn on_subnegotiation(&self, option: u8, body: &[u8]) -> Vec<u8>;
}

/// Agrees to every option, and reports a terminal type and a window size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTelnetPolicy {
    /// Reported in ASCII, with `?` for every other character.
    pub terminal_type: String,
    /// Columns and rows.
    pub window_size: (u16, u16),
}

impl Default for DefaultTelnetPolicy {
    fn default() -> Self {
        Self {
            terminal_type: "ANSI".to_owned(),
            window_size: (80, 25),
        }
    }
}

impl TelnetPolicy for DefaultTelnetPolicy {
    fn terminal_type(&self) -> &str {
        &self.terminal_type
    }

    fn window_size(&self) -> (u16, u16) {
        self.window_size
    }

    fn on_option(&self, command: u8, option: u8) -> Vec<u8> {
        let answer = match command {
            TELNET_DO => TELNET_WILL,
            TELNET_WILL => TELNET_DO,
            TELNET_WONT => TELNET_DONT,
            TELNET_DONT => TELNET_WONT,
            _ => return Vec::new(),
        };
        vec![TELNET_IAC, answer, option]
    }

    fn on_subnegotiation(&self, option: u8, body: &[u8]) -> Vec<u8> {
        let mut answer = vec![TELNET_IAC, TELNET_SB, option];
        match (option, body.first()) {
            (TELNET_TTYPE, Some(&TTYPE_SEND)) => {
                let ascii = |c: char| u8::try_from(c).ok().filter(u8::is_ascii);
                answer.push(TTYPE_IS);
                answer.extend(self.terminal_type.chars().map(|c| ascii(c).unwrap_or(b'?')));
            }
            (TELNET_NAWS, _) => {
                let (cols, rows) = self.window_size;
                let size = [cols.to_be_bytes(), rows.to_be_bytes()].concat();
                answer.extend(escape_iac(&size));
            }
            _ => return Vec::new(),
        }
        answer.extend([TELNET_IAC, TELNET_SE]);
        answer
    }
}
