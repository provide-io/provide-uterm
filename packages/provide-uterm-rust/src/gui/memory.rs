// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! In-memory console stub for tests and offline tooling.

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{GraphicalSession, GuiError, RgbaImage};

/// Hard cap on one framebuffer side (hostile dimension protection).
pub const MAX_DIMENSION: u32 = 8192;

/// A fixed-size framebuffer. A left-button pointer inside it paints the pixel
/// white; keys do nothing.
#[derive(Debug)]
pub struct MemoryGraphicalSession {
    framebuffer: Mutex<RgbaImage>,
}

impl MemoryGraphicalSession {
    /// Dimensions are clamped to `1..=MAX_DIMENSION`.
    pub fn new(width: i64, height: i64) -> Self {
        let clamp = |v: i64| v.clamp(1, i64::from(MAX_DIMENSION)) as u32;
        let (width, height) = (clamp(width), clamp(height));
        Self {
            framebuffer: Mutex::new(RgbaImage {
                width,
                height,
                pixels: vec![0; width as usize * height as usize * 4],
            }),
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
        let mut fb = self.lock();
        let (width, height) = (i64::from(fb.width), i64::from(fb.height));
        if button_mask & 1 != 0 && (0..width).contains(&x) && (0..height).contains(&y) {
            let offset = (y * width + x) as usize * 4;
            fb.pixels[offset..offset + 4].fill(255);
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
