// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Errors from graphical consoles.

use std::sync::Arc;

use crate::gui::GuiError;

/// Why a console session or relay failed.
///
/// Messages never carry credentials; text a server supplied is escaped.
#[derive(Debug, thiserror::Error)]
pub enum VncError {
    /// Reading or writing failed during `step`.
    #[error("{step}: {source}")]
    Io {
        /// What was being read or written.
        step: &'static str,
        /// The underlying failure.
        source: std::io::Error,
    },
    /// `step` took longer than it is allowed to.
    #[error("{0}: timed out")]
    Timeout(&'static str),
    /// A caller-supplied value out of range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    /// The peer does not speak RFB.
    #[error("not an RFB server: {0:?}")]
    NotRfb(String),
    /// The server refused before offering a security type.
    #[error("connection failed: {0}")]
    ConnectionFailed(String),
    /// The server listed no security types.
    #[error("RFB security handshake failed (server offered no types)")]
    NoSecurityTypes,
    /// None of the offered security types is usable.
    #[error("RFB server does not offer security type None (offered {0})")]
    SecurityNotOffered(String),
    /// A single dictated security type this client does not implement.
    #[error("unsupported RFB security type {0}")]
    UnsupportedSecurityType(u32),
    /// The server refused the security handshake.
    #[error("RFB security rejected")]
    SecurityRejected,
    /// A framebuffer side outside `1..=MAX_RFB_DIMENSION`.
    #[error("RFB framebuffer dimensions out of range: {width}x{height}")]
    Dimensions {
        /// Announced width.
        width: i64,
        /// Announced height.
        height: i64,
    },
    /// The announced desktop name is over the cap.
    #[error("RFB desktop name too long: {0}")]
    NameTooLong(u32),
    /// More rectangles than one update may carry.
    #[error("RFB rectangle count too large: {0}")]
    TooManyRects(u16),
    /// A rectangle that does not fit the framebuffer.
    #[error("RFB rect out of bounds: {x},{y} {w}x{h}")]
    RectOutOfBounds {
        /// Left edge.
        x: u16,
        /// Top edge.
        y: u16,
        /// Width.
        w: u16,
        /// Height.
        h: u16,
    },
    /// A rectangle in an encoding the client never asked for.
    #[error("RFB encoding not negotiated: {0}")]
    Encoding(i32),
    /// A server message this client cannot follow.
    #[error("unsupported server message type: {0}")]
    ServerMessage(u8),
    /// A clipboard message over the cap.
    #[error("ServerCutText too large: {0}")]
    CutTextTooLarge(u32),
    /// A client message the relay cannot follow.
    #[error("unknown RFB client message type: {0}")]
    ClientMessage(u8),
    /// A tracker update with a negative or overflowing size.
    #[error("invalid dimensions: w={w}, h={h}")]
    UpdateDimensions {
        /// Width.
        w: i64,
        /// Height.
        h: i64,
    },
    /// Fewer pixels than the rectangle needs.
    #[error("invalid pixel buffer size: expected {need}, got {got}")]
    PixelBuffer {
        /// Bytes required.
        need: usize,
        /// Bytes supplied.
        got: usize,
    },
    /// The litevirt endpoint could not be reached or refused the stream.
    #[error("litevirt: {0}")]
    Litevirt(String),
    /// The session has ended.
    #[error("RFB session is closed")]
    Closed,
    /// Input is arriving faster than the console accepts it.
    #[error("RFB input queue is full")]
    QueueFull,
    /// The session loop was started twice.
    #[error("the session loop is already running")]
    AlreadyRunning,
    /// The outcome of a session loop, shared with everyone waiting on it.
    #[error(transparent)]
    Session(Arc<VncError>),
}

impl From<VncError> for GuiError {
    fn from(err: VncError) -> Self {
        Self::Session(err.to_string())
    }
}

/// Attach the step being performed to an I/O failure.
pub(super) trait Step<T> {
    fn step(self, step: &'static str) -> Result<T, VncError>;
}

impl<T> Step<T> for std::io::Result<T> {
    fn step(self, step: &'static str) -> Result<T, VncError> {
        self.map_err(|source| VncError::Io { step, source })
    }
}
