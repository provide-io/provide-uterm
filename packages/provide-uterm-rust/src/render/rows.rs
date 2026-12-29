// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Screen rows as text and SGR sequences.

use std::fmt::Write as _;

use super::buffer::ANSI_RESET;
use super::style::{cell_style, style_to_sgr, Style};
use crate::vt::{cell_width, Screen, DECSCNM, MAX_DIMENSION};

/// Drawn where a cell holds the empty second half of a wide character whose
/// first half is gone, to recreate that cell: see [`render_row`]. Any wide
/// character would do; this one is blank should a terminal ever show it.
const PLACEHOLDER: &str = "\u{3000}";

/// Renders the top-left `width` by `height` cells of a screen, one string per
/// row, with an SGR sequence wherever the style changes. Each row ends with a
/// reset. Drawn on fresh rows, the rows recreate the cells.
///
/// Each size is clamped to 0..=[`MAX_DIMENSION`]; cells past the screen are
/// blank.
#[must_use]
pub fn render_screen_lines(screen: &Screen, width: i64, height: i64) -> Vec<String> {
    let width = width.min(MAX_DIMENSION);
    let stored_rows = screen.buffer().rows();
    (0..height.min(MAX_DIMENSION))
        .map(|y| render_row(&row_cells(screen, &stored_rows, y, width)))
        .collect()
}

/// The text and style of one cell.
type Cell = (String, Style);

/// One row's cells. Like the reference, a cell the screen does not store is a
/// blank of the default style, even while DECSCNM shows it reversed.
fn row_cells(screen: &Screen, stored_rows: &[i64], y: i64, width: i64) -> Vec<Cell> {
    let reversed = screen.has_mode(DECSCNM);
    let stored = if reversed && stored_rows.binary_search(&y).is_ok() {
        screen.buffer().stored_columns(y)
    } else {
        Vec::new()
    };
    (0..width)
        .map(|x| {
            if reversed && stored.binary_search(&x).is_err() {
                return (" ".to_owned(), Style::default());
            }
            let cell = screen.at(y, x);
            let style = cell_style(&cell);
            (cell.data, style)
        })
        .collect()
}

/// Whether a cell holds what a wide character's second cell does: nothing, or
/// marks.
pub(super) fn is_second_half(text: &str) -> bool {
    text.is_empty() || cell_width(text) == 0
}

/// Text split after its first character.
pub(super) fn split_first(text: &str) -> (&str, &str) {
    let at = text.chars().next().map_or(0, char::len_utf8);
    text.split_at_checked(at).unwrap_or((text, ""))
}

struct RowWriter<'a> {
    out: String,
    last: Option<&'a Style>,
    cols: usize,
}

/// Columns here are 0-based indices; the sequences written are 1-based.
impl<'a> RowWriter<'a> {
    fn put(&mut self, text: &str, style: &'a Style) {
        if self.last != Some(style) {
            self.out.push_str(&style_to_sgr(style));
            self.last = Some(style);
        }
        self.out.push_str(text);
    }

    /// Writes a cell at column `x`.
    ///
    /// Marks join the cell before the cursor. Into the last column the cursor
    /// then rests past it, where autowrap would first move to the next row, so
    /// it is off while a cell with marks is written there.
    fn put_cell(&mut self, text: &str, style: &'a Style, x: usize) {
        if text.is_empty() {
            return;
        }
        let marks = !split_first(text).1.is_empty() || cell_width(text) == 0;
        if marks && x + 1 == self.cols {
            self.out.push_str("\x1b[?7l");
            self.put(text, style);
            self.out.push_str("\x1b[?7h");
        } else {
            self.put(text, style);
        }
    }

    /// CHA to 1-based `column`.
    fn column(&mut self, column: usize) {
        // Writing to a String cannot fail.
        let _ = write!(self.out, "\x1b[{column}G");
    }
}

/// Renders one row so that drawing it on a fresh row recreates every cell.
/// Every port writes the same bytes.
///
/// A wide character is drawn once and takes two cells; the cell after it is
/// recreated by drawing it, so nothing is written for that cell. Combining
/// marks that joined that second cell are written straight after the wide
/// character, which joins them to it again; marks joined to the wide character
/// itself are written with the column set back onto its second cell, which
/// joins them to the wide character instead.
///
/// Two cells cannot be recreated by drawing left to right, and get a cursor
/// move. A wide character whose second half was overwritten is drawn, and the
/// column is then set back onto that half (CHA, not CUB: from the deferred
/// wrap at the last column CUB steps one further). A second half whose first
/// half is gone (overwritten, or deleted) is recreated the way the stream made
/// it: a placeholder wide character drawn in its style, its marks joined to
/// it, and the placeholder's first half deleted (DCH). In the last column,
/// where a wide character has no second half, the placeholder is drawn one
/// column left instead, and the cell there drawn again over its first half.
/// That needs the cell before it to be drawable, so one arrangement is left
/// blank: such a cell in the last column right after another second half (a
/// wide character's, or another such cell). Any marks in it are lost with it.
fn render_row(cells: &[Cell]) -> String {
    let mut w = RowWriter {
        out: String::new(),
        last: None,
        cols: cells.len(),
    };
    let mut x = 0;
    while let Some((data, style)) = cells.get(x) {
        let after = cells.get(x + 1);
        if is_second_half(data) {
            if after.is_some() {
                w.put(PLACEHOLDER, style);
                w.put_cell(data, style, x + 1);
                w.column(x + 1);
                w.out.push_str("\x1b[P\x1b[C");
            } else if let Some((before, before_style)) = x
                .checked_sub(1)
                .and_then(|left| cells.get(left))
                .filter(|(before, _)| !is_second_half(before))
            {
                w.column(x);
                w.put(PLACEHOLDER, style);
                w.put_cell(data, style, x);
                w.column(x);
                w.put_cell(before, before_style, x - 1);
            }
            x += 1;
            continue;
        }
        let Some((after, after_style)) = after.filter(|_| cell_width(data) == 2) else {
            w.put_cell(data, style, x);
            x += 1;
            continue;
        };
        // A wide character with a cell after it. Its own marks are written
        // with the cursor back on that cell, which joins them to the wide
        // character rather than to it.
        let (base, own) = split_first(data);
        w.put(base, style);
        if is_second_half(after) {
            w.put_cell(after, after_style, x + 1);
            if !own.is_empty() {
                w.column(x + 2);
                w.put(own, style);
                if x + 2 < cells.len() {
                    w.column(x + 3);
                }
            }
            x += 2;
        } else {
            w.column(x + 2);
            if !own.is_empty() {
                w.put(own, style);
            }
            x += 1;
        }
    }
    w.out.push_str(ANSI_RESET);
    w.out
}
