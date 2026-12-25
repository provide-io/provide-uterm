// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Drawing, scrolling, and line/character insertion, deletion and erasure.
//!
//! Each method mirrors the corresponding `pyte.screens.Screen` handler with
//! its sparse-buffer quirks: erasing the display rewrites only cells that are
//! explicitly stored, and scrolls move whole stored lines around.

use super::cursor::or_one;
use super::normalize::nfc_normalize;
use super::screen::Row;
use super::wcwidth::{combining_class, point_width};
use super::{Char, Screen, DECAWM, IRM, LNM};

/// The private modes that switch to the alternate screen, as stored.
const ALT_SCREEN_MODES: [i64; 3] = [47 << 5, 1047 << 5, 1049 << 5];

/// The most combining-mark text on one cell, in UTF-8 bytes: what follows its
/// first character. Every mark renormalizes its whole cell, so an endless run
/// of them would cost quadratic time.
const MAX_COMBINING_BYTES: usize = 256;

impl Screen {
    /// Displays characters at the cursor position, advancing the cursor and
    /// wrapping at the right margin when DECAWM is set.
    ///
    /// Zero-width combining characters merge into the preceding cell; any
    /// other unprintable character abandons the rest of `data`, as in pyte.
    pub fn draw(&mut self, data: &str) {
        let charset = if self.shifted {
            self.g1_charset
        } else {
            self.g0_charset
        };

        for c in data.chars() {
            let c = charset.translate(c);
            let width = point_width(u32::from(c));

            // Past the last column: wrap when auto wrap is on, otherwise
            // replace characters already displayed.
            if self.cursor.x == self.columns {
                if self.has_mode(DECAWM) {
                    self.carriage_return();
                    self.line_feed();
                } else if width > 0 {
                    self.cursor.x -= width;
                }
            }

            // In insert mode new characters shift old ones to the right.
            if width > 0 && self.has_mode(IRM) {
                self.insert_characters(width);
            }

            let (x, y) = (self.cursor.x, self.cursor.y);
            // pyte materializes the cursor's line whatever happens next.
            let line = self.buffer.entry(y).or_default();
            match width {
                1 => {
                    line.insert(x, self.cursor.attrs.with_data(c));
                }
                2 => {
                    line.insert(x, self.cursor.attrs.with_data(c));
                    // A two-cell character has a stub slot after it.
                    if x + 1 < self.columns {
                        line.insert(x + 1, self.cursor.attrs.with_data(""));
                    }
                }
                0 if combining_class(u32::from(c)) > 0 => {
                    // The mark joins the previous character, on this line or
                    // the end of the preceding one.
                    if x > 0 {
                        self.combine(y, x - 1, c);
                    } else if y > 0 {
                        self.combine(y - 1, self.columns - 1, c);
                    }
                }
                _ => return,
            }

            if width > 0 {
                self.cursor.x = (x + width).min(self.columns);
            }
        }
    }

    /// Merges a combining mark into the cell at (y, x), unless it does not fit.
    fn combine(&mut self, y: i64, x: i64, mark: char) {
        let last = self.at(y, x);
        let marks: usize = last.data.chars().skip(1).map(char::len_utf8).sum();
        if marks + mark.len_utf8() > MAX_COMBINING_BYTES {
            return;
        }
        let merged = nfc_normalize(&format!("{}{mark}", last.data));
        self.line_mut(y).insert(x, last.with_data(merged));
    }

    /// Moves the cursor down one line in the same column; at the bottom margin
    /// the scrolling region scrolls up.
    ///
    /// A scroll of a region that starts at the top row hands that row to
    /// [`scrolled_off`](Screen::scrolled_off), as xterm keeps it: a region
    /// lower down scrolls rows that are still on the screen. The alternate
    /// screen keeps no history in any terminal, so its scrolls hand nothing
    /// over.
    pub fn index(&mut self) {
        let (top, bottom) = self.margins_or_screen();
        if self.cursor.y != bottom {
            self.cursor_down(0);
            return;
        }
        if top == 0 && self.scrolled_off.is_some() && !self.on_alt_screen() {
            let text = self.row_text(0);
            if let Some(sink) = self.scrolled_off.as_mut() {
                sink(text.trim_end());
            }
        }
        for y in top..bottom {
            let below = self.buffer.remove(&(y + 1)).unwrap_or_default();
            self.buffer.insert(y, below);
        }
        self.buffer.remove(&bottom);
    }

    /// Whether an alternate-screen mode is set.
    fn on_alt_screen(&self) -> bool {
        ALT_SCREEN_MODES.iter().any(|&mode| self.has_mode(mode))
    }

    /// Moves the cursor up one line in the same column; at the top margin the
    /// scrolling region scrolls down.
    pub fn reverse_index(&mut self) {
        let (top, bottom) = self.margins_or_screen();
        if self.cursor.y != top {
            self.cursor_up(0);
            return;
        }
        for y in (top + 1..=bottom).rev() {
            let above = self.buffer.remove(&(y - 1)).unwrap_or_default();
            self.buffer.insert(y, above);
        }
        self.buffer.remove(&top);
    }

    /// Performs an index and, when LNM is set, a carriage return.
    pub fn line_feed(&mut self) {
        self.index();
        if self.has_mode(LNM) {
            self.carriage_return();
        }
    }

    /// Inserts `count` blank lines at the cursor line; lines at and below it
    /// move down, and those pushed past the bottom margin are lost. A noop
    /// when the cursor is outside the scrolling region.
    pub fn insert_lines(&mut self, count: i64) {
        let count = or_one(count);
        let (top, bottom) = self.margins_or_screen();
        if !(top..=bottom).contains(&self.cursor.y) {
            return;
        }
        for y in (self.cursor.y..=bottom).rev() {
            if let Some(line) = self.buffer.remove(&y) {
                let target = y.saturating_add(count);
                if target <= bottom {
                    self.buffer.insert(target, line);
                }
            }
        }
        self.carriage_return();
    }

    /// Deletes `count` lines starting at the cursor line; lines below move up.
    /// A noop when the cursor is outside the scrolling region.
    ///
    /// Quirk preserved from pyte: a line is only replaced when its source is
    /// explicitly stored, so deleting never-touched lines into it leaves its
    /// content in place.
    pub fn delete_lines(&mut self, count: i64) {
        let count = or_one(count);
        let (top, bottom) = self.margins_or_screen();
        if !(top..=bottom).contains(&self.cursor.y) {
            return;
        }
        for y in self.cursor.y..=bottom {
            let source = y.saturating_add(count);
            if source > bottom {
                self.buffer.remove(&y);
            } else if let Some(line) = self.buffer.remove(&source) {
                self.buffer.insert(y, line);
            }
        }
        self.carriage_return();
    }

    /// Inserts `count` blank characters at the cursor position, shifting the
    /// rest of the line right; the cursor does not move.
    pub fn insert_characters(&mut self, count: i64) {
        let count = or_one(count);
        let default = self.default_char();
        let (start, columns) = (self.cursor.x, self.columns);
        let line = self.cursor_line();
        for x in (start..=columns).rev() {
            let cell = line.remove(&x);
            let target = x.saturating_add(count);
            if target <= columns {
                line.insert(target, cell.unwrap_or_else(|| default.clone()));
            }
        }
    }

    /// Deletes `count` characters starting at the cursor position; characters
    /// to the right move left with their attributes.
    pub fn delete_characters(&mut self, count: i64) {
        let count = or_one(count);
        let default = self.default_char();
        let (start, columns) = (self.cursor.x, self.columns);
        let line = self.cursor_line();
        for x in start..columns {
            let source = x.saturating_add(count);
            if source <= columns {
                let cell = line.remove(&source).unwrap_or_else(|| default.clone());
                line.insert(x, cell);
            } else {
                line.remove(&x);
            }
        }
    }

    /// Erases `count` characters starting at the cursor position, giving them
    /// the cursor attributes; the cursor does not move.
    pub fn erase_characters(&mut self, count: i64) {
        let end = self.cursor.x.saturating_add(or_one(count));
        self.erase_cells(self.cursor.x, end.min(self.columns));
    }

    /// Erases in the current line: 0 from the cursor to the end, 1 from the
    /// beginning to the cursor, 2 the complete line; other values are a noop.
    /// Erased cells take the cursor attributes. The private flag is accepted
    /// for stream compatibility and ignored, as in pyte.
    pub fn erase_in_line(&mut self, how: i64, _private: bool) {
        match how {
            0 => self.erase_cells(self.cursor.x, self.columns),
            1 => self.erase_cells(0, self.cursor.x + 1),
            2 => self.erase_cells(0, self.columns),
            _ => {}
        }
    }

    /// Erases in the screen: 0 from the cursor to the end, 1 from the
    /// beginning to the cursor, 2 or 3 the whole display; other values are a
    /// noop. The cursor does not move.
    ///
    /// Quirk preserved from pyte: on full lines only explicitly stored cells
    /// are rewritten with the cursor attributes; unset cells keep rendering as
    /// the default character.
    pub fn erase_in_display(&mut self, how: i64) {
        let rows = match how {
            0 => self.cursor.y + 1..self.lines,
            1 => 0..self.cursor.y,
            2 | 3 => 0..self.lines,
            _ => return,
        };
        for y in rows {
            for cell in self.buffer.entry(y).or_default().values_mut() {
                cell.clone_from(&self.cursor.attrs);
            }
        }
        if how == 0 || how == 1 {
            self.erase_in_line(how, false);
        }
    }

    /// Stores the cursor attributes in columns `start..end` of its line.
    fn erase_cells(&mut self, start: i64, end: i64) {
        let blank: Char = self.cursor.attrs.clone();
        self.cursor_line()
            .extend((start..end).map(|x| (x, blank.clone())));
    }

    /// The stored line under the cursor, created when absent.
    fn cursor_line(&mut self) -> &mut Row {
        self.line_mut(self.cursor.y)
    }
}
