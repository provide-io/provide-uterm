// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Stateful wrapper that bridges matches split across chunks.

use super::detector::PatternDetector;
use super::models::Annotation;
use super::pyformat::PyFormatError;

/// Default bound, in code points, on the tail carried between chunks.
const DEFAULT_MAX_CARRY: usize = 512;

/// Per-stream boundary buffer around a [`PatternDetector`]. Use one instance
/// per logical stream.
#[derive(Debug, Clone)]
pub struct StreamingDetector {
    detector: PatternDetector,
    max_carry: usize,
    carry: String,
}

impl StreamingDetector {
    /// Wrap `detector`; `max_carry == 0` selects the default bound (512).
    pub fn new(detector: PatternDetector, max_carry: usize) -> Self {
        Self {
            detector,
            max_carry: if max_carry == 0 {
                DEFAULT_MAX_CARRY
            } else {
                max_carry
            },
            carry: String::new(),
        }
    }

    /// Scan `text` joined with the carried tail. A match is owned by the chunk
    /// in which it completes.
    pub fn detect(
        &mut self,
        event_type: &str,
        text: &str,
        seq: i64,
    ) -> Result<Vec<Annotation>, PyFormatError> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let window = format!("{}{text}", self.carry);
        let (annotations, match_end) = self.detector.scan(event_type, &window, seq)?;
        // Code points, to mirror Python's window[match_end:][-max_carry:].
        let total = window.chars().count();
        let skip = match_end.max(total.saturating_sub(self.max_carry));
        self.carry = window.chars().skip(skip).collect();
        Ok(annotations)
    }

    /// Forget the carried tail (screen clear, session resync).
    pub fn reset(&mut self) {
        self.carry.clear();
    }
}
