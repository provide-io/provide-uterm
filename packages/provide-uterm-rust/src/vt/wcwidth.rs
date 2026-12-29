// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Character cell widths and combining classes, over tables generated from
//! the reference's own `wcwidth` and `unicodedata2` versions. The
//! `unicode-width` crate is not used: it follows other width rules.

use std::cmp::Ordering;

use super::width_tables::{COMBINING_RANGES, WCWIDTH_RANGES};

/// The value of the range holding `point` in a sorted range table.
fn lookup_range(table: &[(u32, u32, i64)], point: u32) -> Option<i64> {
    table
        .binary_search_by(|&(lo, hi, _)| {
            if hi < point {
                Ordering::Less
            } else if lo > point {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .ok()
        .map(|i| table[i].2)
}

/// The printable cell width of a code point, matching the Python `wcwidth`
/// library: -1 for unprintable control characters, 0 for zero-width
/// characters, 2 for wide characters and 1 otherwise.
pub(super) fn point_width(point: u32) -> i64 {
    // Printable ASCII, the bulk of terminal output.
    if (0x20..0x7f).contains(&point) {
        return 1;
    }
    lookup_range(WCWIDTH_RANGES, point).unwrap_or(1)
}

/// The canonical combining class of a code point, matching
/// `unicodedata.combining` (0 for starters and unassigned code points).
pub(super) fn combining_class(point: u32) -> i64 {
    lookup_range(COMBINING_RANGES, point).unwrap_or(0)
}

/// The width of the first character of a cell's text, which decides how many
/// cells it takes: [`Screen::display`](super::Screen::display) skips the cell
/// after one of width 2, and a second cell holding marks starts with one of
/// width 0. Empty text has no first character and reports 1.
#[must_use]
pub fn cell_width(text: &str) -> i64 {
    text.chars().next().map_or(1, |c| point_width(u32::from(c)))
}
