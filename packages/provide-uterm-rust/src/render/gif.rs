// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The pictures of a GIF on its screen, composed as Pillow does it.
//!
//! The decoder of the `image` crate composes too, but clears to nothing what
//! Pillow gives the color of the screen, and starts from an empty screen.

use gif::{ColorOutput, DecodeOptions, DisposalMethod, Frame};
use image::error::{DecodingError, ImageFormatHint};
use image::{imageops, ImageFormat, Rgba, RgbaImage};

use super::image::{ImageError, MAX_IMAGE_DIMENSION};

const NOTHING: Rgba<u8> = Rgba([0; 4]);

fn damaged(error: gif::DecodingError) -> ImageError {
    let format = ImageFormatHint::Exact(ImageFormat::Gif);
    let error = DecodingError::new(format, error);
    ImageError::Decode(image::ImageError::Decoding(error))
}

/// A color of a table, and the first one for an index the table does not have.
fn color(table: &[u8], index: u8) -> Rgba<u8> {
    let mut colors = table.chunks_exact(3);
    let first = colors.clone().next();
    let found = colors.nth(usize::from(index)).or(first);
    found.map_or(NOTHING, |rgb| Rgba([rgb[0], rgb[1], rgb[2], u8::MAX]))
}

/// Where a picture lies on the screen.
#[derive(Clone, Copy)]
struct Place {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
}

impl Place {
    fn of(picture: &Frame<'_>) -> Self {
        Self {
            left: picture.left.into(),
            top: picture.top.into(),
            width: picture.width.into(),
            height: picture.height.into(),
        }
    }

    const fn lies_on(self, screen: (u32, u32)) -> bool {
        self.left + self.width <= screen.0 && self.top + self.height <= screen.1
    }

    fn cut_from(self, screen: &RgbaImage) -> RgbaImage {
        imageops::crop_imm(screen, self.left, self.top, self.width, self.height).to_image()
    }

    fn filled(self, with: Rgba<u8>) -> RgbaImage {
        RgbaImage::from_pixel(self.width, self.height, with)
    }
}

/// Gives `show` the screen after each picture, and returns the hundredths of a
/// second the first one is shown for.
///
/// A picture may cover a part of the screen only, and its disposal says what
/// becomes of that part before the next one is drawn. One that lies outside the
/// screen is refused: it says how large the screen is, not the picture.
pub(super) fn each_screen(
    data: &[u8],
    mut show: impl FnMut(&RgbaImage) -> Result<(), ImageError>,
) -> Result<u16, ImageError> {
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::Indexed);
    let mut decoder = options.read_info(data).map_err(damaged)?;
    let size = (u32::from(decoder.width()), u32::from(decoder.height()));
    if size.0.max(size.1) > MAX_IMAGE_DIMENSION {
        return Err(ImageError::TooLarge);
    }
    let background = decoder
        .bg_color()
        .and_then(|index| u8::try_from(index).ok());
    let background = background.unwrap_or_default();

    let mut screen = RgbaImage::default();
    // Whether the screen has holes: the first picture decides.
    let mut holes = None;
    let mut disposal = DisposalMethod::Any;
    let mut first_delay = 0;
    while let Some(picture) = decoder.next_frame_info().map_err(damaged)? {
        let place = Place::of(picture);
        if !place.lies_on(size) {
            return Err(ImageError::TooLarge);
        }
        if picture.dispose != DisposalMethod::Any {
            disposal = picture.dispose; // else the one before it holds
        }
        let (hidden, delay) = (picture.transparent, picture.delay);
        let columns = usize::from(picture.width).max(1);
        let mut indices = vec![0; decoder.buffer_size()];
        decoder.read_into_buffer(&mut indices).map_err(damaged)?;
        let table = decoder.palette().map_err(damaged)?;

        let first = holes.is_none();
        let holes = *holes.get_or_insert(hidden.is_some());
        if first {
            first_delay = delay;
            let empty = if holes { NOTHING } else { color(table, 0) };
            screen = RgbaImage::from_pixel(size.0, size.1, empty);
        }
        let afterwards = match disposal {
            DisposalMethod::Any | DisposalMethod::Keep => None,
            DisposalMethod::Previous if first => holes.then(|| place.filled(NOTHING)),
            DisposalMethod::Previous => Some(place.cut_from(&screen)),
            DisposalMethod::Background => Some(place.filled(match hidden {
                None => color(table, background),
                // A screen without holes gets none.
                Some(index) if !holes => color(table, index),
                Some(_) => NOTHING,
            })),
        };
        for (y, row) in (place.top..).zip(indices.chunks(columns)) {
            for (x, index) in (place.left..).zip(row) {
                if hidden != Some(*index) {
                    screen.put_pixel(x, y, color(table, *index));
                }
            }
        }
        show(&screen)?;
        if let Some(afterwards) = afterwards {
            imageops::replace(
                &mut screen,
                &afterwards,
                place.left.into(),
                place.top.into(),
            );
        }
    }
    Ok(first_delay)
}
