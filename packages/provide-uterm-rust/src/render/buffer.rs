// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A virtual terminal over [`Screen`], and the escape sequences around it.

use super::rows::render_screen_lines;
use crate::screen::decode_cp437;
use crate::vt::{Screen, Stream};

/// Resets all SGR attributes.
pub const ANSI_RESET: &str = "\x1b[0m";
/// Hides the cursor.
pub const ANSI_HIDE_CURSOR: &str = "\x1b[?25l";
/// Shows the cursor.
pub const ANSI_SHOW_CURSOR: &str = "\x1b[?25h";
/// Enters the alternate screen.
pub const ANSI_ALT_SCREEN: &str = "\x1b[?1049h";
/// Leaves the alternate screen.
pub const ANSI_EXIT_ALT: &str = "\x1b[?1049l";

/// The CSI sequence that moves the cursor to 1-based `row`, `col`.
#[must_use]
pub fn move_to(row: u32, col: u32) -> String {
    format!("\x1b[{row};{col}H")
}

/// The CSI sequence that erases the whole screen.
#[must_use]
pub const fn clear_screen() -> &'static str {
    "\x1b[2J"
}

/// A virtual terminal: raw CP437 bytes in, ANSI-styled lines out.
#[derive(Debug)]
pub struct AnsiBuffer {
    screen: Screen,
    stream: Stream,
}

impl AnsiBuffer {
    /// A blank terminal. Sizes are clamped as [`Screen::new`] clamps them.
    #[must_use]
    pub fn new(cols: i64, rows: i64) -> Self {
        Self {
            screen: Screen::new(cols, rows),
            stream: Stream::new(),
        }
    }

    /// Resizes the terminal, as [`Screen::resize`] does.
    pub fn resize(&mut self, cols: i64, rows: i64) {
        self.screen.resize(rows, cols);
    }

    /// Returns the terminal to its initial state.
    pub fn reset(&mut self) {
        self.screen.reset();
    }

    /// Feeds raw CP437 bytes through the terminal emulator.
    pub fn feed(&mut self, data: &[u8]) {
        if !data.is_empty() {
            self.stream.feed(&mut self.screen, &decode_cp437(data));
        }
    }

    /// The backing screen.
    #[must_use]
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The top-left `width` by `height` cells as ANSI-styled lines, each
    /// ending with a reset. See [`render_screen_lines`].
    #[must_use]
    pub fn render_lines(&self, width: i64, height: i64) -> Vec<String> {
        render_screen_lines(&self.screen, width, height)
    }
}
