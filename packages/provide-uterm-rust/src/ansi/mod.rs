// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! ANSI color code conversion for BBS terminal output.
//!
//! A pluggable dialect registry converts BBS color tokens to ANSI escape
//! sequences, and upgrade utilities lift 16-color output to 256-color or
//! truecolor. Port of `provide.uterm.ansi` / the Go `ansi` package.
//!
//! Where the Go port differs from the Python reference this module follows
//! Python: bright blue is palette index 39 (Go: 51); base red, blue and
//! magenta RGB values carry the WCAG AA lift; a bold (`1`) 16-color
//! foreground upgrades to its bright entry; and `\d` in color tokens matches
//! any Unicode decimal digit.

mod dialects;
mod registry;
mod upgrade;

pub use registry::{
    normalize_colors, preview_ansi, register_color_dialect, registered_dialects,
    unregister_color_dialect, DialectError, MAX_DIALECTS, MAX_DIALECT_NAME_BYTES,
};
pub use upgrade::{upgrade_to_256, upgrade_to_truecolor};

/// A red/green/blue color triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    /// Red component.
    pub r: u8,
    /// Green component.
    pub g: u8,
    /// Blue component.
    pub b: u8,
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

/// 256-color palette indices for the 16 base BBS colors.
pub const DEFAULT_PALETTE: [u8; 16] = [
    0, 160, 34, 184, 27, 127, 37, 252, // normal
    244, 196, 46, 226, 39, 201, 87, 231, // bright
];

/// Direct RGB values for the 16 base BBS colors.
pub const DEFAULT_RGB: [Rgb; 16] = [
    rgb(0, 0, 0),
    rgb(235, 77, 77),
    rgb(0, 175, 0),
    rgb(215, 175, 0),
    rgb(64, 128, 255),
    rgb(224, 48, 224),
    rgb(0, 175, 175),
    rgb(208, 208, 208),
    rgb(128, 128, 128),
    rgb(255, 0, 0),
    rgb(0, 255, 0),
    rgb(255, 255, 0),
    rgb(0, 175, 255),
    rgb(255, 0, 255),
    rgb(95, 255, 255),
    rgb(255, 255, 255),
];

/// Clears the screen and homes the cursor.
pub const CLEAR_SCREEN: &str = "\x1b[2J\x1b[H";
/// Enables bold text.
pub const BOLD: &str = "\x1b[1m";
/// Resets all SGR attributes.
pub const RESET: &str = "\x1b[0m";

/// Converts a 256-color index to an RGB triple.
#[must_use]
pub fn color256_to_rgb(idx: u8) -> Rgb {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match idx {
        0..=15 => DEFAULT_RGB[usize::from(idx)],
        16..=231 => {
            let n = usize::from(idx - 16);
            rgb(LEVELS[n / 36], LEVELS[n / 6 % 6], LEVELS[n % 6])
        }
        _ => {
            let gray = 8 + (idx - 232) * 10;
            rgb(gray, gray, gray)
        }
    }
}

/// The value of a run of Unicode decimal digits, as Python's `int()` reads it.
fn decimal_value(digits: &str) -> u32 {
    digits
        .chars()
        .fold(0, |acc, c| acc.saturating_mul(10) + digit_value(c))
}

/// The value of one Unicode decimal digit (category Nd).
///
/// Nd code points come in contiguous runs of ten starting at zero, so the
/// value is the distance from the start of the enclosing run, modulo ten.
fn digit_value(c: char) -> u32 {
    if let Some(v) = c.to_digit(10) {
        return v;
    }
    let code = u32::from(c);
    let mut start = code;
    while let Some(previous) = start.checked_sub(1) {
        if !char::from_u32(previous).is_some_and(is_decimal_digit) {
            break;
        }
        start = previous;
    }
    code.saturating_sub(start) % 10
}

fn is_decimal_digit(c: char) -> bool {
    static DIGIT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| dialects::static_regex(r"^\d$"));
    DIGIT.is_match(c.encode_utf8(&mut [0; 4]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants() {
        assert_eq!(CLEAR_SCREEN, "\x1b[2J\x1b[H");
        assert_eq!(BOLD, "\x1b[1m");
        assert_eq!(RESET, "\x1b[0m");
    }

    #[test]
    fn color256() {
        let cases = [
            (0, DEFAULT_RGB[0]),
            (15, DEFAULT_RGB[15]),
            (16, rgb(0, 0, 0)),
            (17, rgb(0, 0, 95)),
            (18, rgb(0, 0, 135)),
            (19, rgb(0, 0, 175)),
            (20, rgb(0, 0, 215)),
            (21, rgb(0, 0, 255)),
            (22, rgb(0, 95, 0)),
            (88, rgb(135, 0, 0)),
            (112, rgb(135, 215, 0)),
            (231, rgb(255, 255, 255)),
            (232, rgb(8, 8, 8)),
            (255, rgb(238, 238, 238)),
        ];
        for (idx, want) in cases {
            assert_eq!(color256_to_rgb(idx), want, "index {idx}");
        }
    }

    #[test]
    fn unicode_digit_values() {
        assert_eq!(decimal_value("007"), 7);
        assert_eq!(decimal_value("\u{661}\u{662}\u{663}"), 123);
        assert_eq!(decimal_value("\u{1d7ff}"), 9);
    }
}
