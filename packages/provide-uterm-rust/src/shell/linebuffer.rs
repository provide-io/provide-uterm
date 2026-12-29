// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The line editor between xterm.js keystrokes and complete command lines.

use std::mem;

/// The reference's cap on characters per line.
pub const DEFAULT_MAX_LINE: usize = 4096;
/// The highest cap [`LineBuffer::with_max_line`] accepts.
pub const MAX_MAX_LINE: usize = 1 << 20;

const CTRL_C: char = '\x03';
const CTRL_D: char = '\x04';
const ESC: char = '\x1b';

/// A line cap outside 1..=[`MAX_MAX_LINE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("max line length {0} is outside 1..={MAX_MAX_LINE}")]
pub struct InvalidMaxLine(pub usize);

/// Accumulates keystrokes into lines, and the echo to show for them.
///
/// - Enter is CR, LF or CR LF.
/// - Backspace is DEL or BS.
/// - Ctrl+C drops the line and completes as `"\x03"`.
/// - Ctrl+D completes the line, or `"\x04"` if it is empty.
/// - CSI and SS3 sequences (arrows, function keys) are swallowed. One split
///   between two feeds is not recognized, as in the reference.
///
/// ```
/// use provide_uterm::shell::LineBuffer;
///
/// let mut buffer = LineBuffer::new();
/// buffer.feed("helq\x7fp\r");
/// assert_eq!(buffer.take_completed(), ["help"]);
/// ```
#[derive(Clone)]
pub struct LineBuffer {
    max_line: usize,
    line: String,
    /// Characters in `line`.
    len: usize,
    echo: String,
    completed: Vec<String>,
}

impl Default for LineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl LineBuffer {
    /// An empty buffer capped at [`DEFAULT_MAX_LINE`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_line: DEFAULT_MAX_LINE,
            line: String::new(),
            len: 0,
            echo: String::new(),
            completed: Vec::new(),
        }
    }

    /// An empty buffer that ignores characters past the first `max_line` of a
    /// line.
    ///
    /// # Errors
    ///
    /// [`InvalidMaxLine`] unless `max_line` is in 1..=[`MAX_MAX_LINE`].
    pub fn with_max_line(max_line: usize) -> Result<Self, InvalidMaxLine> {
        if !(1..=MAX_MAX_LINE).contains(&max_line) {
            return Err(InvalidMaxLine(max_line));
        }
        Ok(Self {
            max_line,
            ..Self::new()
        })
    }

    fn take_line(&mut self) -> String {
        self.len = 0;
        mem::take(&mut self.line)
    }

    /// Processes keystrokes.
    pub fn feed(&mut self, data: &str) {
        let mut rest = data.chars();
        while let Some(ch) = rest.next() {
            match ch {
                '\r' | '\n' => {
                    if ch == '\r' && rest.as_str().starts_with('\n') {
                        rest.next();
                    }
                    self.echo.push_str("\r\n");
                    let line = self.take_line();
                    self.completed.push(line);
                }
                '\x7f' | '\x08' => {
                    if self.line.pop().is_some() {
                        self.len -= 1;
                        self.echo.push_str("\x08 \x08");
                    }
                }
                CTRL_C => {
                    self.take_line();
                    self.echo.push_str("^C\r\n");
                    self.completed.push(CTRL_C.to_string());
                }
                CTRL_D => {
                    self.echo.push_str("\r\n");
                    let line = self.take_line();
                    self.completed.push(if line.is_empty() {
                        CTRL_D.to_string()
                    } else {
                        line
                    });
                }
                ESC => rest = skip_escape(rest.as_str()).chars(),
                ' '.. | '\t' if self.len < self.max_line => {
                    self.line.push(ch);
                    self.len += 1;
                    self.echo.push(ch);
                }
                _ => {}
            }
        }
    }

    /// The echo since the last call.
    #[must_use]
    pub fn take_echo(&mut self) -> String {
        mem::take(&mut self.echo)
    }

    /// The lines completed since the last call.
    #[must_use]
    pub fn take_completed(&mut self) -> Vec<String> {
        mem::take(&mut self.completed)
    }

    /// The line being typed.
    #[must_use]
    pub fn current_line(&self) -> &str {
        &self.line
    }

    /// Drops the line being typed and the pending echo.
    pub fn clear(&mut self) {
        self.take_line();
        self.echo.clear();
    }
}

/// What follows an escape sequence, given what follows its ESC.
fn skip_escape(text: &str) -> &str {
    let mut chars = text.chars();
    match chars.next() {
        Some('[') => {
            // Parameter and intermediate bytes, then the final byte.
            let rest = chars.as_str().trim_start_matches(|c| c < '@');
            rest.strip_prefix(|c| ('@'..='~').contains(&c))
                .unwrap_or(rest)
        }
        Some('O') => {
            chars.next();
            chars.as_str()
        }
        // The character after a lone ESC is read as itself.
        _ => text,
    }
}
