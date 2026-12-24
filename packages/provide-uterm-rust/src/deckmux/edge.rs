// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Viewport to edge-bar range math (Python `_edge.py`).

/// Convert a viewport scroll position to `(top_pct, height_pct)` edge-bar
/// fractions, each rounded to 4 decimals. A non-positive `total_lines` yields
/// the full-height default `(0.0, 1.0)`.
#[must_use]
pub fn viewport_to_edge_range(
    scroll_top_line: i64,
    visible_lines: i64,
    total_lines: i64,
) -> (f64, f64) {
    if total_lines <= 0 {
        return (0.0, 1.0);
    }
    let top = ratio(scroll_top_line, total_lines);
    let height = ratio(visible_lines, total_lines).min(1.0 - top);
    (round4(top), round4(height))
}

/// Convert a line number to an edge-bar position, rounded to 4 decimals.
#[must_use]
pub fn line_to_edge_position(line: i64, total_lines: i64) -> f64 {
    if total_lines <= 0 {
        return 0.0;
    }
    round4(ratio(line, total_lines).min(1.0))
}

/// The center line of a viewport: `scroll_top + visible_lines // 2`.
#[must_use]
pub fn scroll_center_line(scroll_top: i64, visible_lines: i64) -> i64 {
    scroll_top.saturating_add(visible_lines.div_euclid(2))
}

// Line counts far exceed neither 2^52 nor any precision a 4-decimal
// fraction can show.
#[allow(clippy::cast_precision_loss)]
fn ratio(part: i64, total: i64) -> f64 {
    part as f64 / total as f64
}

/// Python `round(x, 4)`: both round the exact binary value half-to-even.
pub(super) fn round4(x: f64) -> f64 {
    format!("{x:.4}").parse().unwrap_or(x)
}
