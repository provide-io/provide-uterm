// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphical console sessions (Go `gui`).
//!
//! A [`GraphicalSession`] is what an operator or agent sees and touches on a
//! remote console; [`encode_rgba`] turns its framebuffer into the PNG bytes
//! every port emits.

mod memory;
mod png;
mod trees;
mod zlibrle;

#[cfg(test)]
mod tests;

pub use memory::{MemoryGraphicalSession, MAX_DIMENSION};
pub use png::{encode_image, encode_rgba};

/// Errors from graphical sessions and the PNG encoder.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GuiError {
    /// A zero, negative or unrepresentable screen size.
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

/// An RGBA8888 framebuffer, row-major with no padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// An active connection to a remote graphical console.
pub trait GraphicalSession: Send + Sync {
    /// Capture the current state of the console.
    fn screenshot(&self) -> Result<RgbaImage, GuiError>;

    /// Move the pointer to `(x, y)` with a button state: bit 0 is left, bit 1
    /// middle, bit 2 right.
    fn inject_pointer(&self, x: i64, y: i64, button_mask: u8) -> Result<(), GuiError>;

    /// Press (`down`) or release the key with X11 keysym `key_sym`.
    fn inject_key(&self, key_sym: u32, down: bool) -> Result<(), GuiError>;

    /// Close the connection.
    fn close(&self) -> Result<(), GuiError>;
}
