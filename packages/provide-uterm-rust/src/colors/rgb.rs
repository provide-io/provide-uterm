// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Nearest-palette-index mapping for (R, G, B) triples.

/// The BBS-canonical 16-color reference palette (xterm/PuTTY defaults).
const PALETTE_16: [[i64; 3]; 16] = [
    [0, 0, 0],
    [0, 0, 205],
    [0, 205, 0],
    [0, 205, 205],
    [205, 0, 0],
    [205, 0, 205],
    [205, 205, 0],
    [229, 229, 229],
    [127, 127, 127],
    [92, 92, 255],
    [92, 255, 92],
    [92, 255, 255],
    [255, 92, 92],
    [255, 92, 255],
    [255, 255, 92],
    [255, 255, 255],
];

fn clamp8(v: i64) -> u8 {
    u8::try_from(v.clamp(0, 255)).unwrap_or(u8::MAX)
}

/// Python's `round(v / 255 * 5)`. `v / 51` never lands on a half, so integer
/// rounding is exact.
fn cube_level(v: u8) -> u8 {
    v.saturating_add(25) / 51
}

/// Maps a triple to the nearest xterm-256 index (16-255): the 6x6x6 cube,
/// or the greyscale ramp when all components are equal. Components are
/// clamped to 0-255.
#[must_use]
pub fn rgb_to_256(r: i64, g: i64, b: i64) -> u8 {
    let (r, g, b) = (clamp8(r), clamp8(g), clamp8(b));
    if r == g && g == b {
        return match r {
            0..=7 => 16,
            249..=255 => 231,
            // int((r - 8) / 247 * 24), at most 255 for r <= 248.
            _ => u8::try_from(232 + u16::from(r - 8) * 24 / 247).unwrap_or(u8::MAX),
        };
    }
    16 + 36 * cube_level(r) + 6 * cube_level(g) + cube_level(b)
}

/// Maps a triple to the nearest base-16 index by Euclidean RGB distance;
/// the lower index wins a tie. Components are clamped to 0-255.
#[must_use]
pub fn rgb_to_16_index(r: i64, g: i64, b: i64) -> u8 {
    let want = [r, g, b].map(|v| i64::from(clamp8(v)));
    let distance = |p: &[i64; 3]| -> i64 { (0..3).map(|i| (want[i] - p[i]).pow(2)).sum() };
    // min_by_key keeps the first of equal elements.
    (0u8..16)
        .min_by_key(|&i| distance(&PALETTE_16[usize::from(i)]))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp() {
        for (input, want) in [
            (-1, 0),
            (-1000, 0),
            (0, 0),
            (128, 128),
            (255, 255),
            (256, 255),
            (99999, 255),
        ] {
            assert_eq!(clamp8(input), want);
        }
    }

    #[test]
    fn integer_arithmetic_matches_pythons_float_expressions() {
        for v in 0u8..=255 {
            let cube = (f64::from(v) / 255.0 * 5.0).round_ties_even();
            assert!(
                (f64::from(cube_level(v)) - cube).abs() < f64::EPSILON,
                "{v}"
            );
        }
        for v in 8u8..=248 {
            let ramp = 232.0 + (f64::from(v - 8) / 247.0 * 24.0).floor();
            let got = f64::from(rgb_to_256(v.into(), v.into(), v.into()));
            assert!((got - ramp).abs() < f64::EPSILON, "{v}");
        }
    }

    #[test]
    fn to_256() {
        let cases = [
            ([0, 0, 0], 16),
            ([7, 7, 7], 16),
            ([8, 8, 8], 232),
            ([248, 248, 248], 255),
            ([249, 249, 249], 231),
            ([255, 255, 255], 231),
            ([255, 0, 0], 196),
            ([0, 255, 0], 46),
            ([0, 0, 255], 21),
            ([300, 0, 0], 196),
            ([-1, 0, 0], 16),
            ([128, 64, 200], 134),
        ];
        for ([r, g, b], want) in cases {
            assert_eq!(rgb_to_256(r, g, b), want, "{r},{g},{b}");
        }
    }

    #[test]
    fn grey_ramp_is_monotonic() {
        let mut previous = 232;
        for v in 8..=248 {
            let got = rgb_to_256(v, v, v);
            assert!(got >= previous, "grey {v} gave {got}");
            previous = got;
        }
    }

    #[test]
    fn to_16() {
        for (want, p) in (0u8..).zip(PALETTE_16.iter()) {
            assert_eq!(rgb_to_16_index(p[0], p[1], p[2]), want);
        }
        let cases = [
            ([255, 255, 255], 15),
            ([255, 92, 92], 12),
            ([1, 1, 1], 0),
            ([200, 5, 5], 4),
            ([400, 400, 400], 15),
            ([-100, -100, -100], 0),
            // Equidistant from indices 1 and 9.
            ([0, 92, 230], 1),
        ];
        for ([r, g, b], want) in cases {
            assert_eq!(rgb_to_16_index(r, g, b), want, "{r},{g},{b}");
        }
    }
}
