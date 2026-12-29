// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! In-memory console stub for tests and offline tooling.

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{GraphicalSession, GuiError, RgbaImage};

/// A fixed-size framebuffer. A left-button pointer inside it paints the pixel
/// white; keys do nothing.
#[derive(Debug)]
pub struct MemoryGraphicalSession {
    framebuffer: Mutex<RgbaImage>,
}

impl MemoryGraphicalSession {
    /// Dimensions are clamped to `1..=MAX_DIMENSION`, as the Go port does.
    #[must_use]
    pub fn new(width: i64, height: i64) -> Self {
        Self {
            framebuffer: Mutex::new(RgbaImage::clamped(width, height)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, RgbaImage> {
        // Pixel writes cannot leave the buffer inconsistent.
        self.framebuffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl GraphicalSession for MemoryGraphicalSession {
    /// A detached copy of the framebuffer.
    fn screenshot(&self) -> Result<RgbaImage, GuiError> {
        Ok(self.lock().clone())
    }

    fn inject_pointer(&self, x: i64, y: i64, button_mask: u8) -> Result<(), GuiError> {
        if button_mask & 1 != 0 {
            self.lock().paint(x, y);
        }
        Ok(())
    }

    fn inject_key(&self, _key_sym: u32, _down: bool) -> Result<(), GuiError> {
        Ok(())
    }

    fn close(&self) -> Result<(), GuiError> {
        Ok(())
    }
}
