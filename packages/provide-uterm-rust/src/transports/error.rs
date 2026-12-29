// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The error every transport operation returns.

use std::error::Error;
use std::fmt;
use std::io;
use std::time::Duration;

use super::close::TransportClosedError;

/// An underlying cause of any type.
pub type BoxError = Box<dyn Error + Send + Sync + 'static>;

/// Which connection attempt ran out of retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryPhase {
    /// The first connection was never established.
    Connect,
    /// An established connection dropped and could not be recovered.
    Reconnect,
}

impl fmt::Display for RetryPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Connect => "connect",
            Self::Reconnect => "reconnect",
        })
    }
}

/// Everything a transport can fail with.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
    /// There is no live connection.
    #[error("Not connected")]
    NotConnected,
    /// The connection has ended.
    #[error(transparent)]
    Closed(#[from] TransportClosedError),
    /// The connection could not be established.
    #[error("Failed to connect to {target}")]
    Connect {
        /// `host:port`, or the URL without its user info, query and fragment.
        target: String,
        /// Why.
        #[source]
        source: BoxError,
    },
    /// The connection was not established in time. The deadline covers the
    /// whole opening: name lookup, TCP, TLS and the protocol handshake.
    #[error("Failed to connect to {target}: timed out after {timeout:?}")]
    ConnectTimeout {
        /// `host:port`, or the URL without its user info, query and fragment.
        target: String,
        /// The deadline that passed.
        timeout: Duration,
    },
    /// The SSH server's host key is not trusted.
    #[error("ssh host key rejected: {0}")]
    HostKeyRejected(String),
    /// The SSH server refused every credential offered.
    #[error("ssh authentication failed for user {user:?}")]
    AuthenticationFailed {
        /// The login user.
        user: String,
    },
    /// A caller-supplied value is out of range or malformed.
    #[error("invalid {name}: {reason}")]
    InvalidParameter {
        /// The parameter.
        name: &'static str,
        /// What is wrong with it. Never contains a secret.
        reason: String,
    },
    /// A bounded buffer is full; the caller must flush it first.
    #[error("write buffer full ({limit} bytes)")]
    BufferFull {
        /// The bound.
        limit: usize,
    },
    /// The retry budget is spent. The last failure is the source.
    #[error("{phase} retries exhausted")]
    RetriesExhausted {
        /// Which attempt gave up.
        phase: RetryPhase,
        /// The last failure.
        #[source]
        source: Box<TransportError>,
    },
    /// An I/O failure with no more specific meaning.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A failure that is not the connection's fault.
    #[error("{0}")]
    Other(String),
}

impl TransportError {
    pub(super) fn invalid(name: &'static str, reason: impl Into<String>) -> Self {
        Self::InvalidParameter {
            name,
            reason: reason.into(),
        }
    }

    /// Whether the failure is a transport drop worth reconnecting for, as
    /// opposed to an error that will simply happen again.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::NotConnected
                | Self::Closed(_)
                | Self::Connect { .. }
                | Self::ConnectTimeout { .. }
                | Self::Io(_)
        )
    }

    /// Whether repeating a connection attempt cannot help: the options are
    /// wrong, the host key is not trusted, or the credentials were refused.
    #[must_use]
    pub fn is_permanent(&self) -> bool {
        matches!(
            self,
            Self::InvalidParameter { .. }
                | Self::HostKeyRejected(_)
                | Self::AuthenticationFailed { .. }
        )
    }
}
