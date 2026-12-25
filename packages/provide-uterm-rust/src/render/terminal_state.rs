// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The terminal state a screen snapshot has to carry besides its cells.
//!
//! A viewer that joins a live session is painted from a snapshot and then fed
//! the rest of the stream, and that stream does not start over for it: each
//! byte assumes the cursor, pen and modes the bytes before it left. A program
//! that paints with relative movement draws in the wrong place on a viewer
//! whose snapshot left the cursor at the end of the painted rows, and in the
//! wrong colors on one that never saw its last SGR.

use std::fmt::Write as _;

use super::buffer::{ANSI_HIDE_CURSOR, ANSI_SHOW_CURSOR};
use super::rows::{is_second_half, split_first};
use super::style::{cell_style, style_to_sgr};
use crate::vt::{cell_width, Char, Margins, Screen, DECAWM, DECOM, IRM, LNM};

/// Private modes are stored multiplied by this (shifted left by 5).
const PRIVATE: i64 = 1 << 5;

/// Application cursor keys.
const DECCKM: i64 = PRIVATE;

/// The alternate-screen modes, in the order re-entered.
const ALT_SCREEN_MODES: [i64; 3] = [47, 1047, 1049];

/// Private modes that change what a controlling viewer's keyboard and mouse
/// send. They are restored only when set.
const INPUT_MODES: [i64; 7] = [1000, 1002, 1003, 1005, 1006, 1015, 2004];

/// The SGR sequence that sets a fresh terminal's pen to `attrs`.
#[must_use]
pub fn pen_sgr(attrs: &Char) -> String {
    style_to_sgr(&cell_style(attrs))
}

/// `CSI ? <mode> h` for each of `modes` that is set.
fn set_private_modes(screen: &Screen, modes: &[i64]) -> String {
    let mut out = String::new();
    for mode in modes.iter().filter(|&m| screen.has_mode(m * PRIVATE)) {
        // Writing to a String cannot fail.
        let _ = write!(out, "\x1b[?{mode}h");
    }
    out
}

/// What must precede the painted rows: the alternate screen, if active. It
/// cannot follow them, because entering it clears.
#[must_use]
pub fn screen_state_prefix(screen: &Screen) -> String {
    let mut entered = set_private_modes(screen, &ALT_SCREEN_MODES);
    if !entered.is_empty() {
        entered.push_str("\x1b[H");
    }
    entered
}

/// The column and bytes that redraw row `y`'s last cell, leaving the cursor
/// deferred: `<column>H<pen><text>`, for a caller to prefix with
/// `ESC [ <row> ;`.
///
/// The cell is drawn again, in its own style, from the column before; a wide
/// character there occupies the last two cells and is redrawn whole. Marks in
/// the cell, or in a wide character's second cell, are written after it with
/// autowrap off: they join the cell before the cursor, which rests past the
/// last column, and the suffix has already turned autowrap on, so they would
/// otherwise wrap to the next row first.
///
/// A last cell holding a second half whose first half is gone, or the second
/// half of a wide character with marks of its own, cannot be drawn that way.
/// [`nearest_last_cell_redraw`] draws those as nearly as can be.
fn exact_last_cell_redraw(screen: &Screen, y: i64) -> Option<String> {
    let last = screen.columns() - 1;
    if is_second_half(&screen.at(y, last).data) {
        if last == 0 {
            return None;
        }
        let before = screen.at(y, last - 1).data;
        if before.chars().count() != 1 || cell_width(&before) != 2 {
            return None;
        }
    }
    Some(nearest_last_cell_redraw(screen, y))
}

/// See [`exact_last_cell_redraw`].
fn nearest_last_cell_redraw(screen: &Screen, y: i64) -> String {
    let last = screen.columns() - 1;
    let mut cell = screen.at(y, last);
    let (mut x, mut marks) = (last, String::new());
    if last > 0 && is_second_half(&cell.data) {
        marks = cell.data;
        x -= 1;
        cell = screen.at(y, x);
    }
    let text = if cell.data.is_empty() {
        " "
    } else {
        &cell.data
    };
    let (first, own) = split_first(text);
    let mut redraw = format!("{}H{}{first}", x + 1, pen_sgr(&cell));
    if !own.is_empty() || !marks.is_empty() {
        // Writing to a String cannot fail.
        let _ = write!(redraw, "\x1b[?7l{own}{marks}\x1b[?7h");
    }
    redraw
}

/// Moves to the cursor, reproducing the deferred wrap at the last column.
///
/// A cursor that has just drawn there rests at `x == columns`, which no CUP
/// can address, so the row's last cell is drawn again (see
/// [`exact_last_cell_redraw`]), which leaves any terminal in the same state.
///
/// Some last cells cannot be drawn so. A cursor gets there deferred when CUU,
/// CUD, IND or RI move it from another row, all of which keep the column. So
/// that is done here too: the cursor is left deferred past a neighbouring
/// row's last cell, redrawn as it is, and moved onto this row with CUD from
/// the row above or CUU from the row below. Either must land on this row
/// despite the scrolling region, and in origin mode the neighbour must be
/// inside it. Only with no such neighbour (a one-row screen, or neighbours
/// that cannot be drawn either) is the last cell drawn as nearly as it can be.
pub(super) fn cursor_placement(screen: &Screen, row: i64) -> String {
    let cursor = screen.cursor();
    if cursor.x < screen.columns() {
        return format!("\x1b[{row};{}H", cursor.x + 1);
    }
    let y = cursor.y;
    if let Some(redraw) = exact_last_cell_redraw(screen, y) {
        return format!("\x1b[{row};{redraw}");
    }
    let Margins { top, bottom } = screen.margins().unwrap_or(Margins {
        top: 0,
        bottom: screen.lines() - 1,
    });
    let origin = screen.has_mode(DECOM);
    for (offset, back, lands) in [(-1, "\x1b[B", y <= bottom), (1, "\x1b[A", y >= top)] {
        let neighbour = y + offset;
        if !lands
            || !(0..screen.lines()).contains(&neighbour)
            || (origin && !(top..=bottom).contains(&neighbour))
        {
            continue;
        }
        if let Some(redraw) = exact_last_cell_redraw(screen, neighbour) {
            return format!("\x1b[{};{redraw}{back}", row + offset);
        }
    }
    format!("\x1b[{row};{}", nearest_last_cell_redraw(screen, y))
}

/// The G0/G1 designations and the shift, unless nothing has touched them.
///
/// The power-on sets (G0 `B`, G1 `0`, shifted in) are sent once the stream has
/// designated any: a viewer's G1 powers on as ASCII, so a program that
/// designated G1 as graphics before it joined would otherwise draw letters at
/// its next SO. Untouched, nothing is sent, because a snapshot is also read as
/// text and `strip_ansi` leaves designations in.
fn charset_state(screen: &Screen) -> String {
    let (g0, g1, shifted) = screen.charsets();
    if (g0, g1, shifted) == ("B", "0", false) && !screen.charsets_designated() {
        return String::new();
    }
    let shift = if shifted { "\x0e" } else { "" };
    format!("\x1b({g0}\x1b){g1}{shift}")
}

/// What must follow the painted rows to leave a terminal in the screen's
/// state.
///
/// `charsets` says whether the stream honours designations and SO/SI at all
/// ([`Stream::use_utf8`](crate::vt::Stream::use_utf8) off); a stream that
/// ignores them has no such state to restore.
///
/// The order is load-bearing: DECSTBM and DECOM both home the cursor, so they
/// come before it is placed; the deferred-wrap redraw needs autowrap on and
/// insert mode off, so their real values come after it.
#[must_use]
pub fn screen_state_suffix(screen: &Screen, charsets: bool) -> String {
    // A region covering the whole screen is no region.
    let margins = screen
        .margins()
        .filter(|m| (m.top, m.bottom) != (0, screen.lines() - 1));
    let origin = screen.has_mode(DECOM);
    let mut out = margins.map_or_else(
        || "\x1b[r".to_owned(),
        |m| format!("\x1b[{};{}r", m.top + 1, m.bottom + 1),
    );
    out.push_str(if origin { "\x1b[?6h" } else { "\x1b[?6l" });
    out.push_str("\x1b[?7h\x1b[4l");
    let offset = margins.filter(|_| origin).map_or(0, |m| m.top);
    out.push_str(&cursor_placement(screen, screen.cursor().y + 1 - offset));
    if !screen.has_mode(DECAWM) {
        out.push_str("\x1b[?7l");
    }
    if screen.has_mode(IRM) {
        out.push_str("\x1b[4h");
    }
    let new_line = screen.has_mode(LNM);
    out.push_str(if new_line { "\x1b[20h" } else { "\x1b[20l" });
    let cursor_keys = screen.has_mode(DECCKM);
    out.push_str(if cursor_keys { "\x1b[?1h" } else { "\x1b[?1l" });
    out.push_str(&set_private_modes(screen, &INPUT_MODES));
    if charsets {
        out.push_str(&charset_state(screen));
    }
    out.push_str(&pen_sgr(&screen.cursor().attrs));
    out.push_str(if screen.cursor().hidden {
        ANSI_HIDE_CURSOR
    } else {
        ANSI_SHOW_CURSOR
    });
    out
}
