// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The VT/ANSI terminal emulator a transport session feeds its output to,
//! over [`crate::vt`].
//!
//! Port of `provide.uterm.emulator` / the Go `emulator` package.
//!
//! ```
//! use provide_uterm::emulator::{EmulatorOptions, TerminalEmulator};
//!
//! let mut emulator = TerminalEmulator::new(EmulatorOptions::default())?;
//! emulator.process(b"\x1b[31mlogin:\x1b[0m ");
//! let snapshot = emulator.get_snapshot();
//! assert!(snapshot.screen.starts_with("login:"));
//! assert!(snapshot.cursor_at_end);
//! # Ok::<(), provide_uterm::emulator::InvalidSize>(())
//! ```

#[cfg(test)]
mod tests;
mod worker;

use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::pycompat::is_py_space;
use crate::render::{render_screen_lines, screen_state_prefix, screen_state_suffix};
use crate::screen::{decode_cp437, Utf8Decoder};
use crate::session::{Cursor, Snapshot};
use crate::vt::{Screen, Stream, TextSink, MAX_DIMENSION};

/// The reference's default width.
pub const DEFAULT_COLS: u32 = 80;
/// The reference's default height.
pub const DEFAULT_ROWS: u32 = 25;
/// The reference's default terminal type.
pub const DEFAULT_TERM: &str = "ANSI";

/// Characters of decoded output kept as [`TerminalEmulator::raw_tail`]. The
/// screen keeps only what is visible, so output that scrolls off within one
/// server turn is found nowhere else. Small, as it rides on every snapshot.
pub const RAW_TAIL_CHARS: usize = 4096;

/// The codec a session's output is decoded with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// Every byte is a character: what a BBS draws its interface in.
    #[default]
    Cp437,
    /// Decoded across reads, so that a character split between two arrives
    /// whole. A UTF-8 session also honours DEC special graphics; in a CP437
    /// one a stray SO in ANSI art stays inert.
    Utf8,
}

/// An encoding other than `cp437` or `utf-8`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown terminal encoding {0:?}")]
pub struct UnknownEncoding(pub String);

impl Encoding {
    /// The name [`FromStr`] reads.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cp437 => "cp437",
            Self::Utf8 => "utf-8",
        }
    }
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Encoding {
    type Err = UnknownEncoding;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        [Self::Cp437, Self::Utf8]
            .into_iter()
            .find(|encoding| encoding.as_str() == name)
            .ok_or_else(|| UnknownEncoding(name.to_owned()))
    }
}

/// A terminal size outside 1x1 to [`MAX_DIMENSION`] squared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("terminal size {cols}x{rows} is outside 1x1 to {MAX_DIMENSION}x{MAX_DIMENSION}")]
pub struct InvalidSize {
    /// Columns asked for.
    pub cols: u32,
    /// Rows asked for.
    pub rows: u32,
}

impl InvalidSize {
    fn check(cols: u32, rows: u32) -> Result<(), Self> {
        let valid = |n: u32| (1..=MAX_DIMENSION).contains(&i64::from(n));
        if valid(cols) && valid(rows) {
            Ok(())
        } else {
            Err(Self { cols, rows })
        }
    }
}

/// Configuration of a [`TerminalEmulator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmulatorOptions {
    /// Width.
    pub cols: u32,
    /// Height.
    pub rows: u32,
    /// Terminal type, reported in snapshots.
    pub term: String,
    /// How output is decoded.
    pub encoding: Encoding,
}

impl Default for EmulatorOptions {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            term: DEFAULT_TERM.to_owned(),
            encoding: Encoding::default(),
        }
    }
}

/// A terminal emulator fed raw bytes.
///
/// Only the visible screen is kept. For history, record the bytes or take the
/// rows from [`set_scrollback_sink`](Self::set_scrollback_sink).
pub struct TerminalEmulator {
    // The size asked for: DECCOLM resizes the screen alone, as in pyte.
    cols: u32,
    rows: u32,
    term: String,
    encoding: Encoding,
    /// One decoder for the whole stream: a read can end inside a character.
    utf8: Utf8Decoder,
    screen: Screen,
    stream: Stream,
    /// The snapshot, until the screen changes.
    cached: Option<Snapshot>,
    raw_tail: String,
    worker: Option<Box<worker::Protocol>>,
}

/// Without the contents of the screen, which may hold a secret.
impl fmt::Debug for TerminalEmulator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalEmulator")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("term", &self.term)
            .field("encoding", &self.encoding)
            .finish_non_exhaustive()
    }
}

impl TerminalEmulator {
    /// A blank terminal.
    ///
    /// # Errors
    ///
    /// [`InvalidSize`] if the size is out of range.
    pub fn new(options: EmulatorOptions) -> Result<Self, InvalidSize> {
        let EmulatorOptions {
            cols,
            rows,
            term,
            encoding,
        } = options;
        InvalidSize::check(cols, rows)?;
        let mut stream = Stream::new();
        // The text is decoded before the stream sees it, so its UTF-8 mode
        // does nothing there but turn DEC special graphics off.
        stream.use_utf8 = encoding != Encoding::Utf8;
        Ok(Self {
            cols,
            rows,
            term,
            encoding,
            utf8: Utf8Decoder::default(),
            screen: Screen::new(cols.into(), rows.into()),
            stream,
            cached: None,
            raw_tail: String::new(),
            worker: None,
        })
    }

    /// Feeds raw output through the emulator.
    pub fn process(&mut self, data: &[u8]) {
        let text = match self.encoding {
            Encoding::Cp437 => decode_cp437(data),
            Encoding::Utf8 => self.utf8.decode(data),
        };
        self.feed(&text);
    }

    pub(crate) fn finish(&mut self) {
        let tail = self.utf8.finish();
        if !tail.is_empty() {
            self.feed(tail);
        }
    }

    pub(crate) fn worker_colors(&mut self, fg: Option<[u8; 3]>, bg: Option<[u8; 3]>) {
        self.worker.get_or_insert_with(Default::default).colors = [fg, bg];
    }

    pub(crate) fn worker_output(&mut self, text: &str) -> (String, String) {
        let mut worker = self.worker.take().unwrap_or_default();
        let result = worker.consume(self, text);
        self.worker = Some(worker);
        result
    }

    fn feed(&mut self, text: &str) {
        self.stream.feed(&mut self.screen, text);
        self.raw_tail.push_str(text);
        let mut last = self.raw_tail.char_indices().rev();
        if let Some((start, _)) = last.nth(RAW_TAIL_CHARS - 1) {
            self.raw_tail.drain(..start);
        }
        self.cached = None;
    }

    /// The last [`RAW_TAIL_CHARS`] characters of decoded output, control
    /// characters and all.
    #[must_use]
    pub fn raw_tail(&self) -> &str {
        &self.raw_tail
    }

    /// The screen's state. `captured_at` is the time of the call.
    // Reading the display stores the rows read, as in pyte, which a later
    // shrinking resize sees: hence `&mut`.
    pub fn get_snapshot(&mut self) -> Snapshot {
        let mut snapshot = match self.cached.take() {
            Some(cached) => cached,
            None => self.take_snapshot(),
        };
        self.cached = Some(snapshot.clone());
        snapshot.captured_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64());
        snapshot
    }

    fn take_snapshot(&mut self) -> Snapshot {
        let lines = self.screen.display();
        let cursor = self.screen.cursor();
        let cursor = Cursor {
            x: cursor.x,
            y: cursor.y,
        };
        let screen = lines.join("\n");
        Snapshot {
            screen_hash: hex::encode(Sha256::digest(&screen)),
            cursor,
            cols: self.cols,
            rows: self.rows,
            term: self.term.clone(),
            cursor_at_end: cursor_at_end(&lines, cursor),
            // As the reference tells it: true for a colon at the end, or
            // blanks other than spaces.
            has_trailing_space: screen.trim_end_matches(is_py_space)
                != screen.trim_end_matches([' ', ':']),
            raw_tail: self.raw_tail.clone(),
            screen,
            ..Snapshot::default()
        }
    }

    /// The screen with its colors, as a string a viewer resumes the live
    /// stream from. Rows are joined with LF; writing it to a terminal takes
    /// CR LF.
    ///
    /// It carries the state that stream goes on from and the cells do not
    /// show: see [`screen_state_prefix`] and [`screen_state_suffix`].
    #[must_use]
    pub fn ansi_screen(&self) -> String {
        let rows = render_screen_lines(&self.screen, self.cols.into(), self.rows.into());
        let mut out = screen_state_prefix(&self.screen);
        out.push_str(&rows.join("\n"));
        // Charsets are state only where the stream honours them.
        out.push_str(&screen_state_suffix(&self.screen, !self.stream.use_utf8));
        if let Some(protocol) = &self.worker {
            protocol.repaint(&mut out);
        }
        out
    }

    /// Hands `sink` each row that scrolls off the top of the main screen, as
    /// plain text without trailing blanks. `None` stops it; a reset does not.
    pub fn set_scrollback_sink(&mut self, sink: Option<TextSink>) {
        self.screen.scrolled_off = sink;
    }

    /// The backing screen.
    #[must_use]
    pub const fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The width.
    #[must_use]
    pub const fn cols(&self) -> u32 {
        self.cols
    }

    /// The height.
    #[must_use]
    pub const fn rows(&self) -> u32 {
        self.rows
    }

    /// Returns the terminal to its initial state. The raw tail stays.
    pub fn reset(&mut self) {
        self.screen.reset();
        self.cached = None;
    }

    /// Resizes the terminal.
    ///
    /// # Errors
    ///
    /// [`InvalidSize`], with the terminal unchanged, if the size is out of
    /// range.
    pub fn resize(&mut self, cols: u32, rows: u32) -> Result<(), InvalidSize> {
        InvalidSize::check(cols, rows)?;
        (self.cols, self.rows) = (cols, rows);
        self.screen.resize(rows.into(), cols.into());
        if let Some(worker) = &mut self.worker {
            worker.resize(rows.into(), cols.into());
        }
        self.cached = None;
        Ok(())
    }
}

/// Whether the cursor is after the last line with text, or at the end of it.
///
/// "At the end" starts two columns early, on purpose: a prompt often leaves
/// one or two characters after the caret, and a tighter check misjudged those
/// of real BBSes (see the reference).
fn cursor_at_end(lines: &[String], cursor: Cursor) -> bool {
    let texts = lines.iter().map(|line| line.trim_end_matches(is_py_space));
    match (0..).zip(texts).filter(|(_, text)| !text.is_empty()).last() {
        Some((y, text)) if y == cursor.y => {
            usize::try_from(cursor.x).is_ok_and(|x| x + 2 >= text.chars().count())
        }
        Some((y, _)) => cursor.y > y,
        None => true,
    }
}
