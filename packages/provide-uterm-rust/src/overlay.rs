// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One key on a local attachment. Keep emulating program output while the
//! prompt owns the local display. Never send these input chunks to the PTY.
//! On every exit path, repaint with the current screen via [`LocalOverlay::restore`].

use crate::vt::cell_width;

/// A prompt must be visible, fit on one line and leave the last column free.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected a visible single-line prompt shorter than the terminal width (2..=2048)")]
pub struct OverlayError;

/// What the caller may do after a local read.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum OverlayEvent {
    /// Read again locally. This includes draining bracketed paste.
    Pending,
    /// A single visible Unicode scalar. The application interprets it.
    Key(char),
    /// Aborted, unsupported or already consumed.
    Cancelled,
}

const PASTE_END: &[u8] = b"\x1b[201~";

enum Input {
    Text(Vec<u8>),
    Escape,
    Sequence(Vec<u8>),
    StringControl(bool),
    Paste(usize),
    Mouse(u8),
    Done,
}

/// Pure terminal I/O state. One instance per local prompt.
pub struct LocalOverlay {
    prompt: Option<String>,
    input: Input,
}

impl LocalOverlay {
    /// Validate the complete label before issuing any terminal output.
    ///
    /// # Errors
    /// Returns [`OverlayError`] for unsafe labels, invalid widths and clipping.
    pub fn new(prompt: &str, cols: usize) -> Result<Self, OverlayError> {
        if !(2..=2048).contains(&cols)
            || prompt.len() > 4 * cols
            || prompt.trim_matches(' ').is_empty()
        {
            return Err(OverlayError);
        }
        let mut remaining = cols;
        for ch in prompt.chars() {
            let cells = usize::try_from(cell_width(ch.encode_utf8(&mut [0; 4])))
                .map_err(|_| OverlayError)?;
            if cells == 0 || cells >= remaining {
                return Err(OverlayError);
            }
            remaining -= cells;
        }
        Ok(Self {
            prompt: Some(prompt.into()),
            input: Input::Text(Vec::new()),
        })
    }

    /// Draw a reverse-video top line on the local terminal only.
    #[must_use]
    pub fn draw(&self) -> String {
        if matches!(self.input, Input::Done) {
            return String::new();
        }
        if let Some(prompt) = &self.prompt {
            return format!("\x1b7\x1b[H\x1b[0m\x1b[2K\x1b[7m{prompt}\x1b[0m\x1b8");
        }
        String::new()
    }

    /// Consume this whole local read. Only the first scalar may be returned.
    /// A lone Escape stays pending until the attachment's timeout or cancellation.
    #[must_use]
    pub fn feed(&mut self, bytes: &[u8]) -> OverlayEvent {
        if matches!(self.input, Input::Done) {
            return OverlayEvent::Cancelled;
        }
        for &byte in bytes {
            if let Some(event) = self.push(byte) {
                self.input = Input::Done;
                return event;
            }
        }
        OverlayEvent::Pending
    }

    fn push(&mut self, byte: u8) -> Option<OverlayEvent> {
        match &mut self.input {
            Input::Text(buf) if buf.is_empty() && byte == 0x1b => self.input = Input::Escape,
            Input::Text(buf) => {
                buf.push(byte);
                match std::str::from_utf8(buf) {
                    Err(err) if err.error_len().is_none() => {}
                    Ok(value) if cell_width(value) > 0 => {
                        return value.chars().next().map(OverlayEvent::Key);
                    }
                    _ => return Some(OverlayEvent::Cancelled),
                }
            }
            Input::Escape => {
                self.input = match byte {
                    b'[' | b'O' => Input::Sequence(vec![byte]),
                    b']' | b'P' | b'X' | b'^' | b'_' => Input::StringControl(false),
                    _ => return Some(OverlayEvent::Cancelled),
                };
            }
            Input::Sequence(prefix) => {
                if (0x40..=0x7e).contains(&byte) {
                    self.input = match (prefix.as_slice(), byte) {
                        (b"[200", b'~') => Input::Paste(0),
                        (b"[", b'M') => Input::Mouse(3),
                        _ => return Some(OverlayEvent::Cancelled),
                    };
                } else if prefix.len() < 5 {
                    prefix.push(byte);
                }
            }
            Input::Paste(matched) => {
                if byte == PASTE_END[*matched] {
                    *matched += 1;
                    if *matched == PASTE_END.len() {
                        return Some(OverlayEvent::Cancelled);
                    }
                } else {
                    *matched = usize::from(byte == 0x1b);
                }
            }
            Input::StringControl(escaped) => {
                if byte == 7 || (*escaped && byte == b'\\') {
                    return Some(OverlayEvent::Cancelled);
                }
                *escaped = byte == 0x1b;
            }
            Input::Mouse(left) => {
                *left -= 1;
                if *left == 0 {
                    return Some(OverlayEvent::Cancelled);
                }
            }
            Input::Done => return Some(OverlayEvent::Cancelled),
        }
        None
    }

    /// Abandon pending input on timeout or disconnect.
    pub fn cancel(&mut self) -> OverlayEvent {
        self.input = Input::Done;
        OverlayEvent::Cancelled
    }

    /// Close and return the attachment's trusted current repaint exactly once.
    /// Use a complete repaint including cursor position, never raw remote output.
    #[must_use]
    pub fn restore(&mut self, screen: &str) -> String {
        self.cancel();
        if self.prompt.take().is_some() {
            screen.to_owned()
        } else {
            String::new()
        }
    }
}
