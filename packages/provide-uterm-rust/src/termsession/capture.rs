// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Output collected for one caller. Python's `TerminalCapture`.

use std::fmt;
use std::sync::Arc;

use super::{lock, Shared};
use crate::emulator::Encoding;
use crate::screen::{decode_cp437, Utf8Decoder};

/// The reference's default for [`capture_output`](super::TransportSession::capture_output).
pub const DEFAULT_CAPTURE_CHARS: usize = 65_536;
/// The most a capture keeps, whatever is asked for.
pub const MAX_CAPTURE_CHARS: usize = 4 * 1024 * 1024;

/// The last characters of a text, up to a number of them.
pub(super) struct Tail {
    max_chars: usize,
    chars: usize,
    text: String,
}

impl Tail {
    pub(super) fn new(max_chars: usize) -> Self {
        Self {
            max_chars: max_chars.clamp(1, MAX_CAPTURE_CHARS),
            chars: 0,
            text: String::new(),
        }
    }

    pub(super) fn append(&mut self, text: &str) {
        self.text.push_str(text);
        self.chars += text.chars().count();
        // Trimmed at twice the size, so that each character is moved once.
        if self.chars > self.max_chars.saturating_mul(2) {
            let kept = self.text().len();
            self.text.drain(..self.text.len() - kept);
            self.chars = self.max_chars;
        }
    }

    pub(super) fn text(&self) -> &str {
        let excess = self.chars.saturating_sub(self.max_chars);
        let start = self.text.char_indices().nth(excess);
        start
            .and_then(|(at, _)| self.text.get(at..))
            .unwrap_or_default()
    }
}

struct Entry {
    id: u64,
    utf8: Utf8Decoder,
    tail: Tail,
}

/// The captures a session is feeding.
#[derive(Default)]
pub(super) struct Captures {
    next_id: u64,
    entries: Vec<Entry>,
}

impl Captures {
    pub(super) fn append(&mut self, data: &[u8], encoding: Encoding) {
        for entry in &mut self.entries {
            let text = match encoding {
                Encoding::Cp437 => decode_cp437(data),
                Encoding::Utf8 => entry.utf8.decode(data),
            };
            entry.tail.append(&text);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Collects a session's output, control frames taken out, until dropped.
pub struct OutputCapture {
    shared: Arc<Shared>,
    id: u64,
}

/// Without the text, which may hold a secret.
impl fmt::Debug for OutputCapture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputCapture").finish_non_exhaustive()
    }
}

impl OutputCapture {
    pub(super) fn new(shared: Arc<Shared>, max_chars: usize) -> Self {
        let id = {
            let mut captures = lock(&shared.captures);
            let id = captures.next_id;
            captures.next_id = id.wrapping_add(1);
            captures.entries.push(Entry {
                id,
                utf8: Utf8Decoder::default(),
                tail: Tail::new(max_chars),
            });
            id
        };
        Self { shared, id }
    }

    /// The output so far, its last characters if there were too many.
    #[must_use]
    pub fn text(&self) -> String {
        lock(&self.shared.captures)
            .entries
            .iter()
            .find(|entry| entry.id == self.id)
            .map(|entry| entry.tail.text().to_owned())
            .unwrap_or_default()
    }
}

impl Drop for OutputCapture {
    fn drop(&mut self) {
        lock(&self.shared.captures)
            .entries
            .retain(|entry| entry.id != self.id);
    }
}
