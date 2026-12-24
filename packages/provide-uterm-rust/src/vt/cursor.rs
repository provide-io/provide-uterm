// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Cursor movement, addressing, tab stops and save/restore.
//!
//! For every method taking a count or coordinate, 0 selects the default, as
//! in pyte, where a 0 CSI parameter behaves like an omitted one. A negative
//! one, which no sequence can carry, selects it too.

use super::screen::Savepoint;
use super::{Screen, DECAWM, DECOM};

/// The deepest the savepoint stack gets. DECSC pushes a cursor for two bytes
/// of input, and pyte never drops one.
const MAX_SAVEPOINTS: usize = 1024;

/// A count or 1-based coordinate, with anything below 1 standing for its
/// default of 1.
pub(super) fn or_one(n: i64) -> i64 {
    n.max(1)
}

impl Screen {
    /// Clamps the cursor within the horizontal screen bounds.
    fn ensure_h_bounds(&mut self) {
        self.cursor.x = self.cursor.x.max(0).min(self.columns - 1);
    }

    /// Clamps the cursor within the vertical screen bounds, or within the
    /// margins when `use_margins` is true or DECOM is set.
    fn ensure_v_bounds(&mut self, use_margins: bool) {
        let (top, bottom) = match self.margins {
            Some(m) if use_margins || self.has_mode(DECOM) => (m.top, m.bottom),
            _ => (0, self.lines - 1),
        };
        self.cursor.y = self.cursor.y.max(top).min(bottom);
    }

    /// Moves the cursor up `count` lines in the same column, stopping at the
    /// top margin.
    pub fn cursor_up(&mut self, count: i64) {
        let (top, _) = self.margins_or_screen();
        self.cursor.y = self.cursor.y.saturating_sub(or_one(count)).max(top);
    }

    /// Moves the cursor up `count` lines to the first column.
    pub fn cursor_up1(&mut self, count: i64) {
        self.cursor_up(count);
        self.carriage_return();
    }

    /// Moves the cursor down `count` lines in the same column, stopping at the
    /// bottom margin.
    pub fn cursor_down(&mut self, count: i64) {
        let (_, bottom) = self.margins_or_screen();
        self.cursor.y = self.cursor.y.saturating_add(or_one(count)).min(bottom);
    }

    /// Moves the cursor down `count` lines to the first column.
    pub fn cursor_down1(&mut self, count: i64) {
        self.cursor_down(count);
        self.carriage_return();
    }

    /// Moves the cursor left `count` columns, stopping at the left margin.
    pub fn cursor_back(&mut self, count: i64) {
        // The previous draw may have ended in the last column, leaving the
        // cursor in the phantom position past it.
        if self.cursor.x == self.columns {
            self.cursor.x -= 1;
        }
        self.cursor.x = self.cursor.x.saturating_sub(or_one(count));
        self.ensure_h_bounds();
    }

    /// Moves the cursor right `count` columns, stopping at the right margin.
    pub fn cursor_forward(&mut self, count: i64) {
        self.cursor.x = self.cursor.x.saturating_add(or_one(count));
        self.ensure_h_bounds();
    }

    /// Moves the cursor to a 1-based (line, column). With DECOM set, line
    /// numbers are relative to the top margin and an address outside the
    /// scrolling region is refused.
    pub fn cursor_position(&mut self, line: i64, column: i64) {
        let mut y = or_one(line).saturating_sub(1);
        if let Some(m) = self.margins {
            if self.has_mode(DECOM) {
                y = y.saturating_add(m.top);
                if y < m.top || y > m.bottom {
                    return;
                }
            }
        }
        self.cursor.x = or_one(column).saturating_sub(1);
        self.cursor.y = y;
        self.ensure_h_bounds();
        self.ensure_v_bounds(false);
    }

    /// Moves the cursor to a 1-based column in the current line.
    pub fn cursor_to_column(&mut self, column: i64) {
        self.cursor.x = or_one(column).saturating_sub(1);
        self.ensure_h_bounds();
    }

    /// Moves the cursor to a 1-based line in the current column. With DECOM
    /// set, the line is relative to the top margin.
    pub fn cursor_to_line(&mut self, line: i64) {
        self.cursor.y = or_one(line).saturating_sub(1);
        if let Some(m) = self.margins {
            if self.has_mode(DECOM) {
                self.cursor.y = self.cursor.y.saturating_add(m.top);
            }
        }
        self.ensure_v_bounds(false);
    }

    /// Moves the cursor to the beginning of the current line.
    pub fn carriage_return(&mut self) {
        self.cursor.x = 0;
    }

    /// Moves the cursor one column left, stopping at the beginning of the line.
    pub fn backspace(&mut self) {
        self.cursor_back(0);
    }

    /// Moves the cursor to the next tab stop, or to the last column when there
    /// are no more stops.
    pub fn tab(&mut self) {
        let next = self
            .tabstops
            .iter()
            .copied()
            .find(|&stop| self.cursor.x < stop);
        self.cursor.x = next.unwrap_or(self.columns - 1);
    }

    /// Sets a horizontal tab stop at the cursor position.
    pub fn set_tab_stop(&mut self) {
        self.tabstops.insert(self.cursor.x);
    }

    /// Clears the tab stop at the cursor position (`how` 0) or all of them
    /// (`how` 3).
    pub fn clear_tab_stop(&mut self, how: i64) {
        match how {
            0 => {
                self.tabstops.remove(&self.cursor.x);
            }
            3 => self.tabstops.clear(),
            _ => {}
        }
    }

    /// Pushes the cursor, charset state and origin/wrap modes onto the
    /// savepoint stack (DECSC). A full stack forgets its oldest savepoint.
    pub fn save_cursor(&mut self) {
        if self.savepoints.len() == MAX_SAVEPOINTS {
            self.savepoints.pop_front();
        }
        self.savepoints.push_back(Savepoint {
            cursor: self.cursor.clone(),
            g0: self.g0_charset,
            g1: self.g1_charset,
            shifted: self.shifted,
            origin: self.has_mode(DECOM),
            wrap: self.has_mode(DECAWM),
        });
    }

    /// Pops the last savepoint (DECRC). With an empty stack the cursor moves
    /// home and origin mode resets.
    ///
    /// As in pyte, a mode the savepoint recorded as unset is left alone: the
    /// restore only ever re-enables.
    pub fn restore_cursor(&mut self) {
        let Some(saved) = self.savepoints.pop_back() else {
            self.reset_mode(false, &[DECOM]);
            self.cursor_position(0, 0);
            return;
        };

        self.g0_charset = saved.g0;
        self.g1_charset = saved.g1;
        self.shifted = saved.shifted;
        if saved.origin {
            self.set_mode(false, &[DECOM]);
        }
        if saved.wrap {
            self.set_mode(false, &[DECAWM]);
        }

        self.cursor = saved.cursor;
        self.ensure_h_bounds();
        self.ensure_v_bounds(true);
    }
}
