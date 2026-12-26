// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a Windows bitmap, with what Pillow reads of it and what it refuses.
//!
//! The decoder of the `image` crate knows other headers and masks than Pillow,
//! and rounds other colors.

use image::{Rgba, RgbaImage};

use super::image::{ImageError, MAX_IMAGE_DIMENSION};
use super::packed::{eight, sample, Numbers};

const FILE_HEADER: usize = 14;
/// The header of OS/2, whose sizes are of two bytes.
const CORE_HEADER: usize = 12;
const HEADERS: [usize; 7] = [CORE_HEADER, 40, 52, 56, 64, 108, 124];
const DEPTHS: [usize; 6] = [1, 4, 8, 16, 24, 32];
/// Where a header says which bits of a pixel are its colors. After a short header
/// it is what follows.
const MASKS_AT: usize = FILE_HEADER + 40;
const MAX_COLORS: usize = 256;
/// A height from here on is one below zero: the picture is written from the top down.
const TOP_DOWN: usize = 0xff00_0000;

/// How the pixels are written: one after the other, in runs, or by masks.
const RAW: usize = 0;
const RUNS_OF_8: usize = 1;
const RUNS_OF_4: usize = 2;
const MASKS: usize = 3;

/// How a pixel is read.
enum Pixel {
    /// It is the number of a color: blue, green and red of each, in so many bytes.
    Numbered(Vec<u8>, usize),
    /// Two bytes: five bits for blue, so many for green, and five for red.
    Sixteen(u32),
    /// At which byte are red, green, blue, and opacity if there is one.
    Bytes([usize; 3], Option<usize>),
}

const PLAIN: Pixel = Pixel::Bytes([2, 1, 0], None);

/// Every arrangement of masks that Pillow reads.
const fn by_masks(bits: usize, masks: [usize; 4]) -> Option<Pixel> {
    Some(match (bits, masks) {
        (16, [0xf800, 0x7e0, 0x1f, _]) => Pixel::Sixteen(6),
        (16, [0x7c00, 0x3e0, 0x1f, _]) => Pixel::Sixteen(5),
        (24, [0xff_0000, 0xff00, 0xff, _]) | (32, [0xff_0000, 0xff00, 0xff, 0]) => PLAIN,
        (32, [0xff00_0000, 0xff_0000, 0xff00, 0]) => Pixel::Bytes([3, 2, 1], None),
        (32, [0xff00_0000, 0xff00, 0xff, 0]) => Pixel::Bytes([3, 1, 0], None),
        (32, [0xff00_0000, 0xff_0000, 0xff00, 0xff]) => Pixel::Bytes([3, 2, 1], Some(0)),
        (32, [0xff, 0xff00, 0xff_0000, 0xff00_0000]) => Pixel::Bytes([0, 1, 2], Some(3)),
        (32, [0xff_0000, 0xff00, 0xff, 0xff00_0000] | [0, 0, 0, 0]) => {
            Pixel::Bytes([2, 1, 0], Some(3))
        }
        (32, [0xff00_0000, 0xff00, 0xff, 0xff_0000]) => Pixel::Bytes([3, 1, 0], Some(2)),
        _ => return None,
    })
}

impl Pixel {
    /// Pixel `x` of a line, `bits` for each.
    fn read(&self, line: &[u8], x: usize, bits: usize) -> Rgba<u8> {
        let byte = |at: usize| line.get(at).copied().unwrap_or_default();
        match self {
            Self::Numbered(colors, step) => {
                let at = sample(line, x, bits) * step;
                // A color that the table does not have is black.
                let of = |place: usize| colors.get(at + place).copied().unwrap_or_default();
                Rgba([of(2), of(1), of(0), u8::MAX])
            }
            Self::Sixteen(greens) => {
                let value = usize::from(byte(2 * x)) | usize::from(byte(2 * x + 1)) << 8;
                let most_green = (1 << greens) - 1;
                Rgba([
                    eight(value >> (5 + greens) & 31, 31),
                    eight(value >> 5 & most_green, most_green),
                    eight(value & 31, 31),
                    u8::MAX,
                ])
            }
            Self::Bytes(colors, opacity) => {
                let of = |place: usize| byte(x * bits / 8 + place);
                let [red, green, blue] = colors.map(of);
                Rgba([red, green, blue, opacity.map_or(u8::MAX, of)])
            }
        }
    }
}

/// Undoes the runs from `at` in the file: the number of each pixel's color, line by
/// line as the file has them.
fn without_runs(
    data: &[u8],
    mut at: usize,
    (width, height): (usize, usize),
    is_four: bool,
) -> Result<Vec<u8>, ImageError> {
    let mut out = vec![0; width * height];
    let half = |pair: u8, i: usize| {
        if i.is_multiple_of(2) {
            pair >> 4
        } else {
            pair & 15
        }
    };
    // How far the line is, and how many pixels there are.
    let (mut x, mut written) = (0, 0);
    let two = |at: usize| match data.get(at..) {
        Some(&[first, second, ..]) => Ok((first, second)),
        _ => Err(ImageError::CutOff),
    };
    while written < out.len() {
        let (count, value) = two(at)?;
        at += 2;
        let left = out.len() - written;
        match (usize::from(count), value) {
            (0, 0) => {
                written = written.next_multiple_of(width);
                x = 0;
            }
            (0, 1) => return Err(ImageError::CutOff),
            (0, 2) => {
                let (right, up) = two(at)?;
                at += 2;
                written += usize::from(right) + usize::from(up) * width;
                x = written % width;
            }
            (0, _) => {
                let length = left.min(value.into());
                let taken = if is_four { length.div_ceil(2) } else { length };
                let bytes = data.get(at..at + taken).ok_or(ImageError::CutOff)?;
                for (i, pixel) in out.iter_mut().skip(written).take(length).enumerate() {
                    *pixel = if is_four {
                        half(bytes[i / 2], i)
                    } else {
                        bytes[i]
                    };
                }
                // The next one begins at an even place of the file.
                at = (at + taken).next_multiple_of(2);
                written += length;
                x += usize::from(value);
            }
            (count, _) => {
                // What overruns the line is left out.
                let length = count.min(width.saturating_sub(x));
                for (i, pixel) in out.iter_mut().skip(written).take(length).enumerate() {
                    *pixel = if is_four { half(value, i) } else { value };
                }
                written += length;
                x += length;
            }
        }
    }
    Ok(out)
}

/// The picture of a bitmap.
pub(super) fn read_bmp(data: &[u8]) -> Result<RgbaImage, ImageError> {
    let numbers = Numbers {
        data,
        is_little: true,
    };
    let long = |offset: usize| numbers.long(FILE_HEADER + offset);
    let short = |offset: usize| numbers.short(FILE_HEADER + offset);
    let size = long(0)?;
    let is_core = size == CORE_HEADER;
    if !HEADERS.contains(&size) {
        return Err(ImageError::Damaged);
    }
    let [width, tall, mut bits, compression, colors] = if is_core {
        [short(4)?, short(6)?, short(10)?, RAW, 0]
    } else {
        [long(4)?, long(8)?, short(14)?, long(16)?, long(32)?]
    };
    let is_top_down = !is_core && tall >= TOP_DOWN;
    let height = if is_top_down { (1 << 32) - tall } else { tall };
    let side = |n: usize| {
        let side = u32::try_from(n).ok();
        let side = side.filter(|side| *side <= MAX_IMAGE_DIMENSION);
        side.ok_or(ImageError::TooLarge)
    };
    let mut out = RgbaImage::new(side(width)?, side(height)?);
    if !DEPTHS.contains(&bits) || compression > MASKS || width * height == 0 {
        return Err(ImageError::Damaged);
    }

    let mut at = FILE_HEADER + size;
    let mut table: &[u8] = &[];
    let step = if is_core { 3 } else { 4 };
    let pixel = match bits {
        _ if compression == MASKS => {
            let count = if size > 52 { 4 } else { 3 };
            let mut masks = [0; 4];
            for (i, mask) in masks.iter_mut().take(count).enumerate() {
                *mask = numbers.long(MASKS_AT + 4 * i)?;
            }
            at = at.max(MASKS_AT + 4 * count);
            by_masks(bits, masks).ok_or(ImageError::Damaged)?
        }
        16 => Pixel::Sixteen(5),
        24 | 32 => PLAIN,
        _ => {
            let colors = if colors == 0 { 1 << bits } else { colors };
            if colors > MAX_COLORS {
                return Err(ImageError::Damaged);
            }
            table = data.get(at..).unwrap_or_default();
            table = table.get(..colors * step).unwrap_or(table);
            Pixel::Numbered(table.to_vec(), step)
        }
    };
    // Some files say that the pixels begin where in truth the palette does, and some
    // say nothing.
    let place = numbers.long(10)?;
    let start = if place == 0 || (bits <= 8 && place == FILE_HEADER + size) {
        at + table.len()
    } else {
        place
    };
    let written = data.get(start..).unwrap_or_default();

    let unrun;
    let mut lines = (width * bits).div_ceil(32) * 4;
    let written = if [RUNS_OF_8, RUNS_OF_4].contains(&compression) {
        if bits > 8 {
            return Err(ImageError::Damaged);
        }
        unrun = without_runs(data, start, (width, height), compression == RUNS_OF_4)?;
        (bits, lines) = (8, width);
        &unrun
    } else {
        written
    };
    if lines * (height - 1) + (width * bits).div_ceil(8) > written.len() {
        return Err(ImageError::CutOff);
    }
    let rows = out.rows_mut().enumerate();
    for (y, row) in rows {
        let line = if is_top_down { y } else { height - 1 - y };
        let line = written.get(line * lines..).unwrap_or_default();
        for (x, out) in row.enumerate() {
            *out = pixel.read(line, x, bits);
        }
    }
    Ok(out)
}
