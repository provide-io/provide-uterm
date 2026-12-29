// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphical console sessions (Go `gui`).
//!
//! A [`GraphicalSession`] is what an operator or agent sees and touches on a
//! remote console; [`encode_rgba`] turns its framebuffer into the PNG bytes
//! every port emits.

mod image;
mod memory;
mod png;
mod trees;
mod zlibrle;

#[cfg(test)]
mod tests;

pub use image::{RgbaImage, MAX_DIMENSION};
pub use memory::MemoryGraphicalSession;
pub use png::{encode_image, encode_rgba, MAX_PIXEL_BYTES};

/// Errors from graphical sessions and the PNG encoder.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GuiError {
    /// A framebuffer side outside `1..=MAX_DIMENSION`.
    #[error("invalid framebuffer dimensions: {width}x{height} (max {MAX_DIMENSION})")]
    FramebufferDimensions {
        /// Requested width.
        width: i64,
        /// Requested height.
        height: i64,
    },
    /// A pixel buffer that does not match the framebuffer's size.
    #[error("pixel buffer length {got} does not match {width}x{height} RGBA ({need})")]
    PixelBufferMismatch {
        /// Width.
        width: i64,
        /// Height.
        height: i64,
        /// Bytes required.
        need: usize,
        /// Bytes supplied.
        got: usize,
    },
    /// A PNG size that is zero, negative or over `MAX_PIXEL_BYTES`.
    #[error("invalid PNG dimensions")]
    InvalidDimensions,
    /// Fewer pixel bytes than the dimensions require.
    #[error("pixel buffer too short: need {need}, got {got}")]
    PixelBufferTooShort {
        /// Bytes required.
        need: usize,
        /// Bytes supplied.
        got: usize,
    },
    /// The remote console failed.
    #[error("graphical session: {0}")]
    Session(String),
}

/// An active connection to a remote graphical console.
pub trait GraphicalSession: Send + Sync {
    /// Capture the current state of the console.
    ///
    /// # Errors
    /// [`GuiError::Session`] when the console capture fails.
    fn screenshot(&self) -> Result<RgbaImage, GuiError>;

    /// Move the pointer to `(x, y)` with a button state: bit 0 is left, bit 1
    /// middle, bit 2 right.
    ///
    /// # Errors
    /// [`GuiError::Session`] when the console delivery fails.
    fn inject_pointer(&self, x: i64, y: i64, button_mask: u8) -> Result<(), GuiError>;

    /// Press (`down`) or release the key with X11 keysym `key_sym`.
    ///
    /// # Errors
    /// [`GuiError::Session`] when the console delivery fails.
    fn inject_key(&self, key_sym: u32, down: bool) -> Result<(), GuiError>;

    /// Close the connection.
    ///
    /// # Errors
    /// [`GuiError::Session`] when the console shutdown fails.
    fn close(&self) -> Result<(), GuiError>;
}
