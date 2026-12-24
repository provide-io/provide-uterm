// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The 16- and 256-color palettes and nearest-color search.

use std::sync::LazyLock;

use crate::ansi::Rgb;

/// One standard 16-color palette entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ansi16Entry {
    /// The color.
    pub rgb: Rgb,
    /// Its SGR foreground code.
    pub fg_code: u8,
    /// Its SGR background code.
    pub bg_code: u8,
}

const fn entry(r: u8, g: u8, b: u8, fg_code: u8) -> Ansi16Entry {
    Ansi16Entry {
        rgb: Rgb { r, g, b },
        fg_code,
        bg_code: fg_code + 10,
    }
}

/// The standard 16-color ANSI palette.
pub const ANSI16_PALETTE: [Ansi16Entry; 16] = [
    entry(0, 0, 0, 30),
    entry(170, 0, 0, 31),
    entry(0, 170, 0, 32),
    entry(170, 85, 0, 33),
    entry(0, 0, 170, 34),
    entry(170, 0, 170, 35),
    entry(0, 170, 170, 36),
    entry(170, 170, 170, 37),
    entry(85, 85, 85, 90),
    entry(255, 85, 85, 91),
    entry(85, 255, 85, 92),
    entry(255, 255, 85, 93),
    entry(85, 85, 255, 94),
    entry(255, 85, 255, 95),
    entry(85, 255, 255, 96),
    entry(255, 255, 255, 97),
];

/// The xterm 256-color palette: the standard 16, the 6x6x6 cube, 24 grays.
#[must_use]
pub fn xterm_256_palette() -> &'static [Rgb; 256] {
    static PALETTE: LazyLock<[Rgb; 256]> = LazyLock::new(|| std::array::from_fn(palette_entry));
    &PALETTE
}

fn palette_entry(index: usize) -> Rgb {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => ANSI16_PALETTE[index].rgb,
        16..=231 => {
            let cube = index - 16;
            Rgb {
                r: LEVELS[cube / 36],
                g: LEVELS[cube / 6 % 6],
                b: LEVELS[cube % 6],
            }
        }
        _ => {
            // 232..=255 gives 8..=238.
            let gray = u8::try_from(8 + 10 * (index - 232)).unwrap_or(u8::MAX);
            Rgb {
                r: gray,
                g: gray,
                b: gray,
            }
        }
    }
}

fn distance_squared(a: Rgb, b: Rgb) -> u32 {
    let square = |x: u8, y: u8| u32::from(x.abs_diff(y)).pow(2);
    square(a.r, b.r) + square(a.g, b.g) + square(a.b, b.b)
}

/// The `(foreground, background)` SGR codes of the nearest of the 16 colors;
/// the first of equally near ones wins.
#[must_use]
pub fn nearest_16(color: Rgb) -> (u8, u8) {
    ANSI16_PALETTE
        .iter()
        .min_by_key(|e| distance_squared(color, e.rgb))
        .map_or((30, 40), |e| (e.fg_code, e.bg_code))
}

/// The xterm palette index of the nearest color; the lowest of equally near
/// ones wins.
#[must_use]
pub fn nearest_256(color: Rgb) -> u8 {
    (0..=u8::MAX)
        .min_by_key(|&i| distance_squared(color, xterm_256_palette()[usize::from(i)]))
        .unwrap_or(0)
}
