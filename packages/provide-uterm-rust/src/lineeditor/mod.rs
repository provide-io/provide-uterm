// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A line editor for terminal input with readline-style shortcuts. Port of
//! `provide.uterm.line_editor` (Go package `lineeditor`).
//!
//! It accumulates input characters until Enter, with cursor tracking,
//! backspace/delete, Ctrl+A/E/B/F/U/K/W shortcuts, password masking and a
//! configurable maximum line length. Cursor movement uses relative VT100
//! sequences, so the editor does not need to know the screen column where input
//! began.

use std::fmt::Write as _;

use thiserror::Error;

#[cfg(test)]
mod tests;

/// Python's `max_length=80` default.
pub const DEFAULT_MAX_LENGTH: usize = 80;

/// Largest configurable line length.
pub const MAX_LINE_LENGTH: usize = 64 * 1024;

/// A maximum line length above [`MAX_LINE_LENGTH`].
#[derive(Debug, Error, PartialEq, Eq)]
#[error("max_length {0} exceeds {MAX_LINE_LENGTH}")]
pub struct InvalidMaxLength(pub usize);

/// The error type a [`WriteFn`] may return.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Terminal-output callback. Its errors propagate to the caller of
/// [`LineEditor::process_char`].
pub type WriteFn = Box<dyn FnMut(&str) -> Result<(), BoxError> + Send>;

/// The write callback failed.
#[derive(Debug, Error)]
#[error("line editor write failed: {source}")]
pub struct WriteError {
    /// The completed line, when the failing write was the echo of Enter.
    pub line: Option<String>,
    /// What the callback returned.
    #[source]
    pub source: BoxError,
}

/// A stateful line editor for terminal sessions.
pub struct LineEditor {
    max_length: usize,
    password_mode: bool,
    on_write: Option<WriteFn>, // None: silent
    buffer: Vec<char>,
    cursor_pos: usize, // 0 = before the first character
}

impl LineEditor {
    /// A new editor. `max_length == 0` selects [`DEFAULT_MAX_LENGTH`];
    /// `on_write` receives all output (echoes and cursor movement).
    ///
    /// # Errors
    /// [`InvalidMaxLength`] above [`MAX_LINE_LENGTH`].
    pub fn new(
        max_length: usize,
        password_mode: bool,
        on_write: Option<WriteFn>,
    ) -> Result<Self, InvalidMaxLength> {
        let mut editor = Self {
            max_length: DEFAULT_MAX_LENGTH,
            password_mode,
            on_write,
            buffer: Vec::new(),
            cursor_pos: 0,
        };
        if max_length != 0 {
            editor.set_max_length(max_length)?;
        }
        Ok(editor)
    }

    /// The maximum number of characters accepted.
    #[must_use]
    pub fn max_length(&self) -> usize {
        self.max_length
    }

    /// Change the maximum line length.
    ///
    /// # Errors
    /// [`InvalidMaxLength`] above [`MAX_LINE_LENGTH`].
    pub fn set_max_length(&mut self, max_length: usize) -> Result<(), InvalidMaxLength> {
        if max_length > MAX_LINE_LENGTH {
            return Err(InvalidMaxLength(max_length));
        }
        self.max_length = max_length;
        Ok(())
    }

    /// Enable or disable password masking.
    pub fn set_password_mode(&mut self, enabled: bool) {
        self.password_mode = enabled;
    }

    /// The current buffer contents.
    #[must_use]
    pub fn buffer(&self) -> String {
        self.buffer.iter().collect()
    }

    /// The cursor's index into the buffer, in characters.
    #[must_use]
    pub fn cursor_pos(&self) -> usize {
        self.cursor_pos
    }

    /// Clear the buffer and cursor.
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.cursor_pos = 0;
    }

    /// Process one input character. Returns the line when Enter completes it.
    ///
    /// # Errors
    /// [`WriteError`] when the write callback fails; the edit has been applied.
    pub fn process_char(&mut self, ch: char) -> Result<Option<String>, WriteError> {
        if ch == '\r' || ch == '\n' {
            let line = self.buffer();
            self.reset();
            return match self.emit("\r\n") {
                Ok(()) => Ok(Some(line)),
                Err(source) => Err(WriteError {
                    line: Some(line),
                    source,
                }),
            };
        }
        let output = self.edit(ch);
        if !output.is_empty() {
            self.emit(&output)
                .map_err(|source| WriteError { line: None, source })?;
        }
        Ok(None)
    }

    fn emit(&mut self, text: &str) -> Result<(), BoxError> {
        match self.on_write.as_mut() {
            Some(write) => write(text),
            None => Ok(()),
        }
    }

    fn display(&self, text: &[char]) -> String {
        if self.password_mode {
            "*".repeat(text.len())
        } else {
            text.iter().collect()
        }
    }

    /// Apply a non-Enter character and return what to echo (empty: nothing).
    fn edit(&mut self, ch: char) -> String {
        match ch {
            '\x7f' | '\x08' => self.backspace(),
            // Ctrl+A: beginning of line.
            '\x01' => match std::mem::take(&mut self.cursor_pos) {
                0 => String::new(),
                moved => format!("\x1b[{moved}D"),
            },
            // Ctrl+E: end of line.
            '\x05' => {
                let moved = self.buffer.len() - self.cursor_pos;
                self.cursor_pos = self.buffer.len();
                match moved {
                    0 => String::new(),
                    moved => format!("\x1b[{moved}C"),
                }
            }
            // Ctrl+B: left one character.
            '\x02' if self.cursor_pos > 0 => {
                self.cursor_pos -= 1;
                "\x1b[D".to_owned()
            }
            // Ctrl+F: right one character.
            '\x06' if self.cursor_pos < self.buffer.len() => {
                self.cursor_pos += 1;
                "\x1b[C".to_owned()
            }
            // Ctrl+U: kill from the start of the line to the cursor.
            '\x15' if self.cursor_pos > 0 => self.kill_back_to(0),
            // Ctrl+K: kill from the cursor to the end of the line.
            '\x0b' if self.cursor_pos < self.buffer.len() => {
                self.buffer.truncate(self.cursor_pos);
                "\x1b[K".to_owned()
            }
            // Ctrl+W: kill the word before the cursor.
            '\x17' if self.cursor_pos > 0 => {
                let mut pos = self.cursor_pos;
                while pos > 0 && self.buffer[pos - 1] == ' ' {
                    pos -= 1;
                }
                while pos > 0 && self.buffer[pos - 1] != ' ' {
                    pos -= 1;
                }
                self.kill_back_to(pos)
            }
            '\x02' | '\x06' | '\x15' | '\x0b' | '\x17' => String::new(),
            _ => self.insert(ch),
        }
    }

    fn backspace(&mut self) -> String {
        if self.cursor_pos == 0 {
            return String::new();
        }
        self.cursor_pos -= 1;
        self.buffer.remove(self.cursor_pos);
        // Left 1, redraw the tail, blank the leftover column, move back.
        let tail = &self.buffer[self.cursor_pos..];
        format!("\x08{} \x1b[{}D", self.display(tail), tail.len() + 1)
    }

    fn kill_back_to(&mut self, pos: usize) -> String {
        let deleted = self.cursor_pos - pos;
        self.buffer.drain(pos..self.cursor_pos);
        self.cursor_pos = pos;
        let remaining = &self.buffer[pos..];
        let mut seq = format!("\x1b[{deleted}D{}\x1b[K", self.display(remaining));
        if !remaining.is_empty() {
            // Writing to a String cannot fail.
            let _ = write!(seq, "\x1b[{}D", remaining.len());
        }
        seq
    }

    fn insert(&mut self, ch: char) -> String {
        if self.buffer.len() >= self.max_length {
            return "\x07".to_owned();
        }
        self.buffer.insert(self.cursor_pos, ch);
        self.cursor_pos += 1;
        let tail_len = self.buffer.len() - self.cursor_pos;
        let shown = self.display(&self.buffer[self.cursor_pos - 1..]);
        if tail_len == 0 {
            shown
        } else {
            // Mid-line insert: echo, redraw the tail, move the cursor back.
            format!("{shown}\x1b[{tail_len}D")
        }
    }
}
