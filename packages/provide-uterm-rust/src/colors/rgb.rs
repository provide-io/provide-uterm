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
    v.clamp(0, 255) as u8
}

/// Maps a triple to the nearest xterm-256 index (16-255): the 6x6x6 cube,
/// or the greyscale ramp when all components are equal. Components are
/// clamped to 0-255.
pub fn rgb_to_256(r: i64, g: i64, b: i64) -> u8 {
    let (r, g, b) = (clamp8(r), clamp8(g), clamp8(b));
    if r == g && g == b {
        return match r {
            0..=7 => 16,
            249..=255 => 231,
            _ => 232 + (f64::from(r - 8) / 247.0 * 24.0) as u8,
        };
    }
    // Python's round() is round-half-even.
    let cube = |v: u8| (f64::from(v) / 255.0 * 5.0).round_ties_even() as u8;
    16 + 36 * cube(r) + 6 * cube(g) + cube(b)
}

/// Maps a triple to the nearest base-16 index by Euclidean RGB distance;
/// the lower index wins a tie. Components are clamped to 0-255.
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
