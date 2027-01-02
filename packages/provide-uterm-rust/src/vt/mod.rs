// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! In-memory VT102/Linux terminal emulator (`Screen` + `Stream`).
//!
//! Reproduces the observable semantics of pyte's `Screen` and `Stream`,
//! quirks included, so output rendered through this module matches what pyte
//! produces for the same input. Counterpart of the Go package `vt`.
//!
//! ```
//! use provide_uterm::vt::{Screen, Stream};
//!
//! let mut screen = Screen::new(80, 24);
//! let mut stream = Stream::new();
//! stream.feed(&mut screen, "\x1b[1;31mhello\r\n");
//! assert!(screen.display()[0].starts_with("hello"));
//! ```
//!
//! [`Stream`] takes already-decoded text, mirroring pyte's str-based stream.
//! Unlike Go, whose stream keeps a pointer to its screen, [`Stream::feed`]
//! borrows the screen for the call, so one owner can hold both side by side.
//!
//! Counts, coordinates and modes are `i64`, as Go's `int`: the cursor may sit
//! one past the last column, and 0 selects a parameter's default.
//!
//! # Limits
//!
//! No input or argument panics, and what a stream can make a screen hold is
//! bounded. The caps on saved cursors, marks per cell, sequence parameters and
//! title length are the reference's (`_vt_limits.py`); [`MAX_DIMENSION`] is
//! this crate's own. All are far past what a program uses.

mod charset_tables;
mod charsets;
mod cursor;
mod edit;
mod graphics;
mod modes;
mod norm_tables;
mod normalize;
mod screen;
mod sgr;
mod stream;
mod wcwidth;
mod width_tables;

#[cfg(test)]
mod tests;

use std::borrow::Cow;

pub use modes::{DECAWM, DECCOLM, DECOM, DECSCNM, DECTCEM, IRM, LNM};
pub use screen::{BufferView, Screen, TextSink};
pub use stream::Stream;
pub use wcwidth::cell_width;

/// The most columns, or lines, a [`Screen`] takes: larger sizes are clamped to
/// it, and ones below 1 to 1. DECALN stores every cell of the screen for four
/// bytes of input, so the size is what bounds a screen's memory.
pub const MAX_DIMENSION: i64 = 2048;

/// A single styled on-screen character, mirroring `pyte.screens.Char`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Char {
    /// The cell contents: normally one character, but empty for the stub cell
    /// following a full-width character, and possibly followed by combining
    /// marks that NFC normalization could not merge.
    pub data: String,
    /// Foreground: a color name (`default`, `red`, `brightred`, ...) or hex
    /// digits for 256/true color.
    pub fg: Cow<'static, str>,
    /// Background, in the same form as `fg`.
    pub bg: Cow<'static, str>,
    /// Bold.
    pub bold: bool,
    /// Worker faint intensity.
    pub dim: bool,
    /// SGR 8 conceals glyphs without removing their text.
    pub concealed: bool,
    /// Italics.
    pub italics: bool,
    /// Underscore.
    pub underscore: bool,
    /// Strikethrough.
    pub strikethrough: bool,
    /// Reverse video.
    pub reverse: bool,
    /// Blink.
    pub blink: bool,
}

impl Default for Char {
    /// pyte's `Char(" ")`: a space with default attributes.
    fn default() -> Self {
        Self {
            data: " ".to_owned(),
            fg: Cow::Borrowed("default"),
            bg: Cow::Borrowed("default"),
            bold: false,
            dim: false,
            concealed: false,
            italics: false,
            underscore: false,
            strikethrough: false,
            reverse: false,
            blink: false,
        }
    }
}

impl Char {
    /// These attributes around other text, as `Char._replace(data=...)`.
    fn with_data(&self, data: impl Into<String>) -> Self {
        Self {
            data: data.into(),
            fg: self.fg.clone(),
            bg: self.bg.clone(),
            ..*self
        }
    }
}

/// The screen cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    /// 0-based column; equals the screen's column count after a draw into the
    /// last column (the phantom position).
    pub x: i64,
    /// 0-based line.
    pub y: i64,
    /// The attributes applied to newly drawn characters.
    pub attrs: Char,
    /// Whether the cursor is hidden (DECTCEM reset).
    pub hidden: bool,
}

/// The scrolling region selected by DECSTBM, as 0-based inclusive lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Margins {
    /// First line of the region.
    pub top: i64,
    /// Last line of the region.
    pub bottom: i64,
}
