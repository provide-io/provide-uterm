// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How a transport connection ended (port of `transports/close.go`).

use std::fmt;
use std::io;

use super::error::BoxError;

/// Which side ended a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloseInitiator {
    /// This side ended the connection.
    Local,
    /// The peer ended the connection.
    Remote,
    /// The transport cannot tell which side ended it.
    Unknown,
}

impl CloseInitiator {
    /// The spelling shared with the other ports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for CloseInitiator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a transport connection ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportClose {
    /// The side that ended the connection.
    pub initiator: CloseInitiator,
    /// Protocol close code, when the protocol has one (WebSocket). `None` is
    /// distinct from a code of zero.
    pub code: Option<u16>,
    /// Protocol close reason, when one was given.
    pub reason: String,
    /// Transport-specific description, such as the underlying error.
    pub detail: String,
}

impl TransportClose {
    /// A close by `initiator` with nothing else known.
    #[must_use]
    pub fn new(initiator: CloseInitiator) -> Self {
        Self {
            initiator,
            code: None,
            reason: String::new(),
            detail: String::new(),
        }
    }

    /// Sets the reason.
    #[must_use]
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = reason.into();
        self
    }

    /// Sets the detail.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    /// One line: the initiator, then code and reason, then any detail in
    /// parentheses. Byte-identical to Python's `TransportClose.summary()`.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut text = format!("{} close", self.initiator);
        if let Some(code) = self.code {
            text.push(' ');
            text.push_str(&code.to_string());
        }
        if !self.reason.is_empty() {
            text.push(' ');
            text.push_str(&self.reason);
        }
        if !self.detail.is_empty() {
            text.push_str(" (");
            text.push_str(&self.detail);
            text.push(')');
        }
        text
    }
}

/// Returned by a transport when its connection has ended.
#[derive(Debug, thiserror::Error)]
#[error("{message} ({})", close.summary())]
pub struct TransportClosedError {
    /// The transport's description of the failure, without the close.
    pub message: String,
    /// How the connection ended.
    pub close: TransportClose,
    /// The underlying cause, if any.
    #[source]
    pub source: Option<BoxError>,
}

impl TransportClosedError {
    /// A closed error with no underlying cause.
    #[must_use]
    pub fn new(message: impl Into<String>, close: TransportClose) -> Self {
        Self {
            message: message.into(),
            close,
            source: None,
        }
    }

    /// Attaches the underlying cause.
    #[must_use]
    pub fn with_source(mut self, source: impl Into<BoxError>) -> Self {
        self.source = Some(source.into());
        self
    }
}

/// Describes a connection that ended with a socket error. A peer reset is the
/// remote end closing; anything else (a broken pipe, say) cannot say who did.
#[must_use]
pub fn close_from_io_error(error: &io::Error) -> TransportClose {
    let initiator = if error.kind() == io::ErrorKind::ConnectionReset {
        CloseInitiator::Remote
    } else {
        CloseInitiator::Unknown
    };
    TransportClose::new(initiator).with_detail(format!("{:?}: {error}", error.kind()))
}

/// One WebSocket close frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsCloseFrame {
    /// Status code.
    pub code: u16,
    /// Reason text, possibly empty.
    pub reason: String,
}

/// Attributes a WebSocket close to the side whose close frame came first.
/// `received_then_sent` only matters when both frames exist.
#[must_use]
pub fn close_from_ws_frames(
    received: Option<&WsCloseFrame>,
    sent: Option<&WsCloseFrame>,
    received_then_sent: bool,
    detail: &str,
) -> TransportClose {
    let (initiator, frame) = match (received, sent) {
        (Some(frame), None) => (CloseInitiator::Remote, Some(frame)),
        (Some(frame), Some(_)) if received_then_sent => (CloseInitiator::Remote, Some(frame)),
        (_, Some(frame)) => (CloseInitiator::Local, Some(frame)),
        (None, None) => (CloseInitiator::Unknown, None),
    };
    TransportClose {
        initiator,
        code: frame.map(|f| f.code),
        reason: frame.map(|f| f.reason.clone()).unwrap_or_default(),
        detail: detail.to_owned(),
    }
}
