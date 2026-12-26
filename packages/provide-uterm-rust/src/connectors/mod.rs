// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a hosted session is connected to. Go package `connectors`; reference
//! `provide.uterm.server.connectors`.
//!
//! [`build`] makes a [`Connector`] of a named type from its
//! `connector_config`: `telnet`, `ssh` and `websocket` dial a remote host,
//! `shell` is a demonstration that lives in memory, `ushell` runs a few commands
//! of its own ([`crate::shell`]), `pty` runs a program of this machine, and
//! `pty_capture` watches a shell somebody else runs. All but the first two drive
//! a [`TransportSession`]. A server lets only its admins set up `ushell` and the
//! last two.
//!
//! [`register`] adds a type of your own. A [`TransportConnector`] around a
//! [`ConnectionTransport`](crate::transports::ConnectionTransport) does all of
//! [`Connector`] but the connection itself; `examples/custom_connector.rs` is
//! a complete one.
//!
//! As in Go, and unlike the reference: the hub overlay the reference draws
//! around a remote session's screen is not drawn, though `hub_overlay` is
//! accepted.
//!
//! A configuration is checked in full before anything is opened, and a value
//! of the wrong type is an error, not an absence. A remote peer's address is
//! checked against [`peer`] before any of it reaches a session.

mod base;
mod config;
pub mod peer;
mod permanent;
mod registry;
mod remote;
mod shell;
mod ushell;
mod wsurl;

#[cfg(unix)]
mod capture;
#[cfg(unix)]
mod capturetransport;
#[cfg(unix)]
mod pty;
#[cfg(unix)]
mod ptytransport;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::emulator::InvalidSize;
use crate::pty::InputMode;
use crate::pycompat::str_repr;
use crate::session::Snapshot;
use crate::termsession::{TransportSession, WatchEvent};
use crate::transports::TransportError;

pub use base::{Label, SessionFactory, TransportConnector};
#[cfg(unix)]
pub use capture::MAX_SCROLLBACK_ROWS;
#[cfg(unix)]
pub use capturetransport::{CaptureTransport, ResizeHook, MAX_REDRAW_BYTES};
pub use peer::EgressBlocked;
#[cfg(unix)]
pub use ptytransport::PtyTransport;
pub(crate) use ushell::ushell;

pub use registry::{build, register, registered_types, Factory};

#[cfg(unix)]
const LOGGER: &str = "uterm.connectors";

/// The most output chunks a connector holds for [`Connector::events`].
pub const MAX_EVENTS: usize = 256;

/// Why a connector was not built, or could not do as asked.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConnectorError {
    /// No connector has this type name.
    #[error("unsupported connector_type: {}", str_repr(.0))]
    UnknownType(String),
    /// Configuration keys the connector does not have.
    #[error("unknown {kind} connector_config keys: [{}]", quoted(.keys))]
    UnknownKeys {
        /// The connector type.
        kind: &'static str,
        /// The keys, sorted.
        keys: Vec<String>,
    },
    /// A configuration value that cannot be used. Never quotes a credential.
    #[error("{0}")]
    InvalidConfig(String),
    /// More was typed than the session can still hear.
    #[error("the session is busy: what was typed is lost")]
    Busy,
    /// An input mode other than `open` or `hijack`.
    #[error("invalid mode: {0}")]
    InvalidMode(String),
    /// The target or its peer is at an address connectors may not reach.
    #[error(transparent)]
    Blocked(#[from] EgressBlocked),
    /// A program or a capture socket of this machine cannot be had with this
    /// configuration.
    #[cfg(unix)]
    #[error(transparent)]
    Local(#[from] crate::pty::PtyError),
    /// The terminal size is out of range.
    #[error(transparent)]
    Size(#[from] InvalidSize),
    /// Connecting, sending or closing failed.
    #[error(transparent)]
    Transport(TransportError),
}

impl From<TransportError> for ConnectorError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::Connect { target, source } => {
                let source = match source.downcast() {
                    Ok(blocked) => return Self::Blocked(*blocked),
                    Err(source) => source,
                };
                #[cfg(unix)]
                let source = match source.downcast() {
                    Ok(local) => return Self::Local(*local),
                    Err(source) => source,
                };
                Self::Transport(TransportError::Connect { target, source })
            }
            other => Self::Transport(other),
        }
    }
}

fn quoted(keys: &[String]) -> String {
    let quoted: Vec<_> = keys.iter().map(|key| str_repr(key)).collect();
    quoted.join(", ")
}

/// One chunk of output, as it came off the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputEvent {
    /// The bytes.
    pub data: Vec<u8>,
    /// When it came, in seconds since the epoch.
    pub ts: f64,
}

/// What a connector tells whoever watches it.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Notice<'a> {
    /// Bytes off the wire, before the emulator has seen them.
    Output(&'a [u8]),
    /// Text put out by what has no emulator.
    Text(&'a str),
    /// The screen is another one, and no output says so.
    Repaint,
    /// Somebody typed a command that says who may type from now on.
    Mode(InputMode),
}

/// Called with each [`Notice`]. It must not block.
pub type NoticeWatch = Box<dyn Fn(Notice<'_>) + Send + Sync>;

/// A session's upstream, as its runtime drives it. Go's `Connector`,
/// Python's `SessionConnector`.
#[async_trait]
pub trait Connector: Send + Sync {
    /// Opens the upstream. Does nothing while it is open; opens it anew if it
    /// has ended.
    ///
    /// # Errors
    ///
    /// When it cannot be opened, or is not allowed to be.
    async fn start(&self) -> Result<(), ConnectorError>;

    /// Closes the upstream. Idempotent.
    ///
    /// # Errors
    ///
    /// When closing fails. The connector is stopped all the same.
    async fn stop(&self) -> Result<(), ConnectorError>;

    /// Whether the upstream is open.
    fn is_connected(&self) -> bool;

    /// Sends what the user typed. Dropped if the upstream is not open.
    ///
    /// # Errors
    ///
    /// When sending fails.
    async fn handle_input(&self, data: &str) -> Result<(), ConnectorError>;

    /// Applies `pause`, `resume` or `step`. Any other action does nothing.
    fn handle_control(&self, action: &str);

    /// Sets the input mode, `open` or `hijack`. `open` ends a pause.
    ///
    /// # Errors
    ///
    /// [`ConnectorError::InvalidMode`].
    fn set_mode(&self, mode: &str) -> Result<(), ConnectorError>;

    /// Takes a changed configuration, all of it, while it runs. `false` when
    /// only a restart can apply it, as for most connectors.
    ///
    /// # Errors
    ///
    /// When a connector could not be built from it. Nothing has changed then.
    fn reconfigure(&self, _config: &Map<String, Value>) -> Result<bool, ConnectorError> {
        Ok(false)
    }

    /// Clears the emulated screen and drops the buffered output. The upstream
    /// hears nothing of it.
    fn clear(&self);

    /// The screen; empty before the first start and after a stop.
    fn snapshot(&self) -> Snapshot;

    /// The connector's state in readable lines. Holds no credentials.
    fn analysis(&self) -> String;

    /// The last [`MAX_EVENTS`] chunks of output, oldest first.
    fn events(&self) -> Vec<OutputEvent>;

    /// The live session, from a successful start until a stop. `None` for a
    /// connector that has no upstream.
    fn session(&self) -> Option<Arc<TransportSession>> {
        None
    }

    /// Whether there is a screen to show: from a successful start until a
    /// stop, also when the upstream has ended.
    fn has_screen(&self) -> bool {
        self.session().is_some()
    }

    /// Has `watch` called with whatever the connector shows from now on, until
    /// it is stopped. Does nothing without a screen.
    fn add_watch(&self, watch: NoticeWatch) {
        if let Some(session) = self.session() {
            session.add_watch(Box::new(move |event| {
                watch(match event {
                    WatchEvent::Output(data) => Notice::Output(data),
                    WatchEvent::Resized { .. } => Notice::Repaint,
                });
            }));
        }
    }

    /// What a connector that observes somebody else's shell also offers.
    fn capture_state(&self) -> Option<&dyn CaptureState> {
        None
    }
}

/// What a server keeps of a `pty_capture` session across its own restart: the
/// rows that scrolled off its screen, and the screen to begin from.
pub trait CaptureState: Send + Sync {
    /// Keeps the newest `lines` rows of scrollback, beginning with `rows`:
    /// what the session had kept before this connector. 0 keeps none.
    fn keep_scrollback(&self, lines: usize, rows: &[String]);

    /// The rows that scrolled off the top, as plain text, oldest first.
    fn scrollback(&self) -> Vec<String>;

    /// Has the next start begin from `screen`, an
    /// [`ansi_screen`](TransportSession::ansi_screen) of `cols` x `rows`.
    ///
    /// # Errors
    ///
    /// [`InvalidSize`], and nothing is restored.
    fn restore_screen(&self, screen: &str, cols: u16, rows: u16) -> Result<(), InvalidSize>;
}
