// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Scaling a picture with Lanczos' filter, pixel for pixel as Pillow does it.
//!
//! Pillow's `Resample.c` for channels of eight bits: weights are fixed-point
//! numbers, the rows are scaled first and the columns after, and colors are
//! scaled multiplied by their opacity, so that a pixel nobody sees does not
//! color its neighbours.

use std::f64::consts::PI;

use image::{Rgba, RgbaImage};

/// How far the filter reaches, in pixels of the smaller picture.
const REACH: f64 = 3.0;
/// The bits of a weight below one.
const PRECISION: u32 = 22;

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        (x * PI).sin() / (x * PI)
    }
}

/// The filter, up to [`REACH`]. Nobody asks for what is beyond, where it is nothing.
fn lanczos(x: f64) -> f64 {
    sinc(x) * sinc(x / REACH)
}

/// The pixel at a place, which may lie before the first one.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a place in a picture
fn pixel(place: f64) -> u32 {
    place.max(0.0) as u32
}

/// A weight in units of `1 / 2^PRECISION`, rounded away from zero at the half.
#[allow(clippy::cast_possible_truncation)] // a few times 2^PRECISION at most
fn fixed(weight: f64) -> i64 {
    (weight * f64::from(1 << PRECISION)).round() as i64
}

/// The first pixel that a new one is made of, and how much of each from there.
type Mix = (u32, Vec<i64>);

fn mixes(from: u32, to: u32) -> Vec<Mix> {
    let scale = f64::from(from) / f64::from(to);
    let stretch = scale.max(1.0);
    let reach = REACH * stretch;
    let mix = |index: u32| {
        let center = (f64::from(index) + 0.5) * scale;
        let first = pixel(center - reach + 0.5);
        let end = pixel(center + reach + 0.5).min(from);
        let parts = (first..end).map(|at| lanczos((f64::from(at) - center + 0.5) / stretch));
        let whole: f64 = parts.clone().sum();
        (first, parts.map(|part| fixed(part / whole)).collect())
    };
    (0..to).map(mix).collect()
}

/// The pixels mixed.
fn mixed(pixels: impl Iterator<Item = Rgba<u8>>, weights: &[i64]) -> Rgba<u8> {
    let mut sums = [1_i64 << (PRECISION - 1); 4];
    for (weight, Rgba(channels)) in weights.iter().zip(pixels) {
        for (sum, channel) in sums.iter_mut().zip(channels) {
            *sum += i64::from(channel) * weight;
        }
    }
    Rgba(sums.map(|sum| u8::try_from((sum >> PRECISION).max(0)).unwrap_or(u8::MAX)))
}

fn scale_rows(source: &RgbaImage, to: u32) -> RgbaImage {
    let columns = mixes(source.width(), to);
    let mut out = RgbaImage::new(to, source.height());
    for (new, old) in out.rows_mut().zip(source.rows()) {
        for (pixel, (first, weights)) in new.zip(&columns) {
            let first = usize::try_from(*first).unwrap_or(usize::MAX);
            *pixel = mixed(old.clone().skip(first).copied(), weights);
        }
    }
    out
}

fn scale_columns(source: &RgbaImage, to: u32) -> RgbaImage {
    let lines = mixes(source.height(), to);
    let mut out = RgbaImage::new(source.width(), to);
    for ((x, y), pixel) in (0..to)
        .flat_map(|y| (0..source.width()).map(move |x| (x, y)))
        .zip(out.pixels_mut())
    {
        if let Some((first, weights)) = lines.get(usize::try_from(y).unwrap_or(usize::MAX)) {
            *pixel = mixed(
                (*first..source.height()).map(|y| *source.get_pixel(x, y)),
                weights,
            );
        }
    }
    out
}

/// Runs `f` over each pixel's color channels and alpha.
fn map_alpha(pixels: &mut RgbaImage, f: impl Fn(u32, u32) -> u32) {
    for Rgba([r, g, b, a]) in pixels.pixels_mut() {
        for channel in [r, g, b] {
            let value = f(u32::from(*channel), u32::from(*a));
            *channel = u8::try_from(value).unwrap_or(u8::MAX);
        }
    }
}

/// `value * opacity / 255`, rounded without a division.
pub(super) const fn weakened(value: u32, opacity: u32) -> u32 {
    let product = value * opacity + 128;
    ((product >> 8) + product) >> 8
}

fn restored(value: u32, opacity: u32) -> u32 {
    (255 * value).checked_div(opacity).unwrap_or(value)
}

/// The picture in another size.
pub(super) fn resample(source: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if source.dimensions() == (width, height) {
        return source.clone();
    }
    let mut out = source.clone();
    map_alpha(&mut out, weakened);
    // The colors in between are whole numbers, so the order is seen in what comes out.
    let wide = 2 * i64::from(source.width().saturating_sub(width));
    let is_high_first = i64::from(source.height()) - i64::from(height) > wide;
    for is_high in [is_high_first, !is_high_first] {
        if is_high && height != out.height() {
            out = scale_columns(&out, height);
        } else if !is_high && width != out.width() {
            out = scale_rows(&out, width);
        }
    }
    map_alpha(&mut out, restored);
    out
}
