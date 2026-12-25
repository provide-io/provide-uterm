// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The client's copy of a remote screen.

use super::error::VncError;
use super::rfb::Rect;
use crate::gui::RgbaImage;

/// A framebuffer updated by raw RGBA rectangles.
#[derive(Debug, Clone)]
pub struct FramebufferTracker {
    image: RgbaImage,
}

/// The part of `[at, at + len)` inside `[0, side)`, as (offset into the
/// source, offset into the screen, length).
fn clip(at: i64, len: i64, side: u32) -> Option<(usize, usize, usize)> {
    let start = at.max(0);
    let end = at.saturating_add(len).min(side.into());
    let visible = usize::try_from(end.checked_sub(start)?).ok()?;
    let source = usize::try_from(start.checked_sub(at)?).ok()?;
    (visible > 0).then_some((source, usize::try_from(start).ok()?, visible))
}

impl FramebufferTracker {
    /// A transparent-black screen.
    ///
    /// # Errors
    /// [`VncError::Dimensions`] for a side outside `1..=MAX_RFB_DIMENSION`.
    pub fn new(width: i64, height: i64) -> Result<Self, VncError> {
        RgbaImage::new(width, height, None)
            .map(|image| Self { image })
            .map_err(|_| VncError::Dimensions { width, height })
    }

    /// Copy a `w`×`h` RGBA rectangle to `(x, y)`; whatever falls outside the
    /// screen is clipped, and bytes beyond the rectangle are ignored.
    ///
    /// # Errors
    /// [`VncError::UpdateDimensions`] for a negative or overflowing size;
    /// [`VncError::PixelBuffer`] for too few pixels.
    pub fn apply_raw_update(
        &mut self,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
        pixels: &[u8],
    ) -> Result<(), VncError> {
        let sizes = usize::try_from(w).ok().zip(usize::try_from(h).ok());
        let Some((stride, need)) = sizes.and_then(|(w, h)| {
            let stride = w.checked_mul(4)?;
            Some((stride, stride.checked_mul(h)?))
        }) else {
            return Err(VncError::UpdateDimensions { w, h });
        };
        if pixels.len() < need {
            return Err(VncError::PixelBuffer {
                need,
                got: pixels.len(),
            });
        }
        let (Some((src_x, dst_x, cols)), Some((src_y, dst_y, rows))) = (
            clip(x, w, self.image.width()),
            clip(y, h, self.image.height()),
        ) else {
            return Ok(());
        };
        let screen_stride = self.image.width() as usize * 4;
        let source = pixels.chunks_exact(stride).skip(src_y).take(rows);
        let screen = self
            .image
            .pixels_mut()
            .chunks_exact_mut(screen_stride)
            .skip(dst_y);
        for (from, to) in source.zip(screen) {
            // Both ranges lie inside their rows: `clip` bounds them.
            if let (Some(from), Some(to)) = (
                from.get(src_x * 4..(src_x + cols) * 4),
                to.get_mut(dst_x * 4..(dst_x + cols) * 4),
            ) {
                to.copy_from_slice(from);
            }
        }
        Ok(())
    }

    /// Copy what is on screen at `from` to `to`. The two may overlap.
    ///
    /// # Errors
    /// [`VncError::RectOutOfBounds`] when either leaves the screen; nothing is
    /// drawn.
    pub(super) fn copy_rect(&mut self, from: (u16, u16), to: Rect) -> Result<(), VncError> {
        let screen = (self.image.width(), self.image.height());
        let source = Rect {
            x: from.0,
            y: from.1,
            ..to
        };
        source.check_inside(screen)?;
        to.check_inside(screen)?;
        let stride = self.image.width() as usize;
        let at = |x: u16, y: usize| (y * stride + usize::from(x)) * 4;
        let rows = usize::from(to.h);
        for i in 0..rows {
            // Downwards from the last row, so that none is overwritten before
            // it is read.
            let row = if to.y > source.y { rows - 1 - i } else { i };
            let start = at(source.x, usize::from(source.y) + row);
            self.image.pixels_mut().copy_within(
                start..start + usize::from(to.w) * 4,
                at(to.x, usize::from(to.y) + row),
            );
        }
        Ok(())
    }

    /// A detached copy of the screen.
    #[must_use]
    pub fn image(&self) -> RgbaImage {
        self.image.clone()
    }
}
