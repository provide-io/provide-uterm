// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The portable framebuffer (Python `RgbaImage`).

use super::GuiError;

/// Hard cap on one framebuffer side (hostile dimension protection).
pub const MAX_DIMENSION: u32 = 8192;

/// An RGBA8888 framebuffer, row-major with no padding. Its buffer always
/// matches its dimensions.
#[derive(Clone, PartialEq, Eq)]
pub struct RgbaImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// A screen may show anything, so pixels are never printed.
impl std::fmt::Debug for RgbaImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RgbaImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

fn byte_len(width: u32, height: u32) -> usize {
    // Both sides are at most MAX_DIMENSION, so this cannot overflow.
    width as usize * height as usize * 4
}

impl RgbaImage {
    /// A framebuffer holding `pixels`, or transparent black when `None`.
    ///
    /// # Errors
    /// [`GuiError::FramebufferDimensions`] for a side outside
    /// `1..=MAX_DIMENSION`; [`GuiError::PixelBufferMismatch`] for a buffer of
    /// the wrong length.
    pub fn new(width: i64, height: i64, pixels: Option<Vec<u8>>) -> Result<Self, GuiError> {
        let side = |v: i64| {
            u32::try_from(v)
                .ok()
                .filter(|v| (1..=MAX_DIMENSION).contains(v))
        };
        let (Some(w), Some(h)) = (side(width), side(height)) else {
            return Err(GuiError::FramebufferDimensions { width, height });
        };
        let need = byte_len(w, h);
        let pixels = pixels.unwrap_or_else(|| vec![0; need]);
        if pixels.len() != need {
            return Err(GuiError::PixelBufferMismatch {
                width,
                height,
                need,
                got: pixels.len(),
            });
        }
        Ok(Self {
            width: w,
            height: h,
            pixels,
        })
    }

    /// A blank framebuffer with each side clamped to `1..=MAX_DIMENSION`.
    pub(super) fn clamped(width: i64, height: i64) -> Self {
        let clamp =
            |v: i64| u32::try_from(v.clamp(1, i64::from(MAX_DIMENSION))).unwrap_or(MAX_DIMENSION);
        let (width, height) = (clamp(width), clamp(height));
        Self {
            width,
            height,
            pixels: vec![0; byte_len(width, height)],
        }
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The `width * height * 4` pixel bytes.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The pixel bytes, mutably; the length cannot change.
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Paint `(x, y)` opaque white; outside the screen is a no-op.
    pub(super) fn paint(&mut self, x: i64, y: i64) {
        let inside = |v: i64, side: u32| u32::try_from(v).ok().filter(|&v| v < side);
        if let (Some(x), Some(y)) = (inside(x, self.width), inside(y, self.height)) {
            let offset = (y as usize * self.width as usize + x as usize) * 4;
            if let Some(pixel) = self.pixels.get_mut(offset..offset + 4) {
                pixel.fill(255);
            }
        }
    }
}
