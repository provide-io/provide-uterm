// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Screen-history buffering and idle detection.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use super::error::DetectionError;
use super::limits::{MAX_BUFFER_SIZE, MAX_SCREEN_BYTES};
use super::models::Snapshot;

/// Source of the current time in fractional Unix seconds (`time.time()`).
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

/// The wall clock.
#[must_use]
pub fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    })
}

/// A buffered screen snapshot with timing metadata.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ScreenBuffer {
    /// Screen text.
    pub screen: String,
    /// Screen hash.
    pub screen_hash: String,
    /// The source snapshot.
    pub snapshot: Snapshot,
    /// Capture time.
    pub captured_at: f64,
    /// Prompt matched on this screen, empty when none.
    pub matched_prompt_id: String,
    /// Seconds since the screen last changed.
    pub time_since_last_change: f64,
}

/// A bounded screen history.
pub struct BufferManager {
    max_size: usize,
    buffer: VecDeque<ScreenBuffer>,
    last_hash: String,
    last_change_time: f64,
    clock: Clock,
}

impl BufferManager {
    /// Retain at most `max_size` screens, timed by the wall clock.
    ///
    /// # Errors
    /// [`DetectionError::InvalidParameter`] above [`MAX_BUFFER_SIZE`].
    pub fn new(max_size: usize) -> Result<Self, DetectionError> {
        Self::with_clock(max_size, system_clock())
    }

    /// Like [`Self::new`] with an explicit clock.
    ///
    /// # Errors
    /// [`DetectionError::InvalidParameter`] above [`MAX_BUFFER_SIZE`].
    pub fn with_clock(max_size: usize, clock: Clock) -> Result<Self, DetectionError> {
        if max_size > MAX_BUFFER_SIZE {
            return Err(DetectionError::InvalidParameter(format!(
                "buffer size {max_size} exceeds {MAX_BUFFER_SIZE}"
            )));
        }
        Ok(Self {
            max_size,
            buffer: VecDeque::new(),
            last_hash: String::new(),
            last_change_time: 0.0,
            clock,
        })
    }

    /// Buffer a snapshot and return its entry. An oversized screen keeps its
    /// hash and timing but neither its text nor its snapshot.
    pub fn add_screen(&mut self, snapshot: &Snapshot) -> ScreenBuffer {
        let now = snapshot
            .get("captured_at")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| (self.clock)());
        let text = |key| {
            snapshot
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let screen_hash = text("screen_hash");
        let since = if self.last_change_time > 0.0 {
            now - self.last_change_time
        } else {
            0.0
        };
        if screen_hash != self.last_hash {
            self.last_hash.clone_from(&screen_hash);
            self.last_change_time = now;
        }
        let oversized = snapshot
            .get("screen")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() > MAX_SCREEN_BYTES);
        let entry = ScreenBuffer {
            screen: if oversized {
                String::new()
            } else {
                text("screen")
            },
            screen_hash,
            snapshot: if oversized {
                Snapshot::new()
            } else {
                snapshot.clone()
            },
            captured_at: now,
            matched_prompt_id: String::new(),
            time_since_last_change: since,
        };
        self.buffer.push_back(entry.clone());
        while self.buffer.len() > self.max_size {
            self.buffer.pop_front();
        }
        entry
    }

    /// Record the prompt matched on the newest screen.
    pub(super) fn mark_latest(&mut self, prompt_id: &str) {
        if let Some(last) = self.buffer.back_mut() {
            prompt_id.clone_into(&mut last.matched_prompt_id);
        }
    }

    /// The `n` most recent screens, oldest first.
    #[must_use]
    pub fn get_recent(&self, n: usize) -> Vec<&ScreenBuffer> {
        self.buffer
            .iter()
            .skip(self.buffer.len().saturating_sub(n))
            .collect()
    }

    /// Whether the screen has been unchanged for `threshold_seconds`.
    #[must_use]
    pub fn detect_idle_state(&self, threshold_seconds: f64) -> bool {
        if self.last_change_time == 0.0 || self.last_hash.is_empty() {
            return false;
        }
        (self.clock)() - self.last_change_time >= threshold_seconds
    }

    /// Number of buffered screens.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    /// Whether nothing is buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Configured capacity.
    #[must_use]
    pub fn max_size(&self) -> usize {
        self.max_size
    }

    /// Empty the buffer and reset change tracking.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.last_hash.clear();
        self.last_change_time = 0.0;
    }
}
