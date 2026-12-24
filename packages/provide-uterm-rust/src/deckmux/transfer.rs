// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control transfer and the non-owner keystroke queue (Python `_transfer.py`).

use std::fmt;
use std::sync::Mutex;

use super::protocol::{
    encode_keys_display, make_control_transfer, Message, QueueMode, TransferReason,
};
use super::{lock, DeckMuxError};

/// Cap, in characters, on each user's raw keystroke buffer.
pub const MAX_QUEUE_LENGTH: usize = 256;

/// Cap on users with a queue; the oldest queue is dropped to admit another.
/// Queues outlive connections, so without a cap reconnects would accumulate.
pub const MAX_QUEUED_USERS: usize = 1024;

#[derive(Default)]
struct State {
    /// `(user id, raw keys)`, oldest first.
    queues: Vec<(String, String)>,
    warning_sent: bool,
}

impl State {
    fn position(&self, user_id: &str) -> Option<usize> {
        self.queues.iter().position(|(id, _)| id == user_id)
    }
}

/// Queued keystrokes may be passwords, so they are never printed.
impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("State")
            .field("queued_users", &self.queues.len())
            .field("warning_sent", &self.warning_sent)
            .finish()
    }
}

/// Computes transfer decisions and payloads; it does not own the input lease.
#[derive(Debug)]
pub struct TransferManager {
    auto_idle_s: f64,
    queue_mode: QueueMode,
    state: Mutex<State>,
}

impl TransferManager {
    /// `auto_idle_s <= 0` disables auto-transfer.
    ///
    /// # Errors
    /// [`DeckMuxError::InvalidIdleThreshold`] when `auto_idle_s` is not finite.
    pub fn new(auto_idle_s: f64, queue_mode: QueueMode) -> Result<Self, DeckMuxError> {
        if !auto_idle_s.is_finite() {
            return Err(DeckMuxError::InvalidIdleThreshold);
        }
        Ok(Self::unchecked(auto_idle_s, queue_mode))
    }

    /// For callers that already hold a finite threshold.
    pub(super) fn unchecked(auto_idle_s: f64, queue_mode: QueueMode) -> Self {
        Self {
            auto_idle_s,
            queue_mode,
            state: Mutex::default(),
        }
    }

    /// Whether idle owners lose control automatically.
    #[must_use]
    pub fn auto_transfer_enabled(&self) -> bool {
        self.auto_idle_s > 0.0
    }

    /// The configured idle threshold in seconds.
    #[must_use]
    pub fn auto_idle_s(&self) -> f64 {
        self.auto_idle_s
    }

    /// The keystroke queue mode.
    #[must_use]
    pub fn queue_mode(&self) -> QueueMode {
        self.queue_mode
    }

    /// Buffer keystrokes, keeping the last [`MAX_QUEUE_LENGTH`] characters,
    /// and return the display string.
    pub fn queue_keystroke(&self, user_id: &str, raw_keys: &str) -> String {
        // Never copy more of the input than can be kept.
        let start = raw_keys
            .char_indices()
            .rev()
            .nth(MAX_QUEUE_LENGTH - 1)
            .map_or(0, |(i, _)| i);
        let tail = raw_keys.get(start..).unwrap_or(raw_keys);

        let mut state = lock(&self.state);
        let index = state.position(user_id).unwrap_or_else(|| {
            if state.queues.len() >= MAX_QUEUED_USERS {
                state.queues.remove(0);
            }
            state.queues.push((user_id.to_owned(), String::new()));
            state.queues.len() - 1
        });
        let buffer = &mut state.queues[index].1;
        buffer.push_str(tail);
        let excess = buffer.chars().count().saturating_sub(MAX_QUEUE_LENGTH);
        if let Some((cut, _)) = buffer.char_indices().nth(excess) {
            buffer.drain(..cut);
        }
        encode_keys_display(buffer)
    }

    /// Remove and return a user's raw buffer.
    pub fn flush_queue(&self, user_id: &str) -> String {
        let mut state = lock(&self.state);
        state
            .position(user_id)
            .map(|i| state.queues.remove(i).1)
            .unwrap_or_default()
    }

    /// Drop a user's buffer.
    pub fn clear_queue(&self, user_id: &str) {
        self.flush_queue(user_id);
    }

    /// The display form of a user's buffer.
    pub fn get_queue_display(&self, user_id: &str) -> String {
        let state = lock(&self.state);
        state
            .position(user_id)
            .map(|i| encode_keys_display(&state.queues[i].1))
            .unwrap_or_default()
    }

    /// `(should_warn, should_transfer)` for the owner's idle time. A warning
    /// is issued once, within 10 seconds of the threshold.
    pub fn check_auto_transfer(&self, owner_idle_s: f64, queued_users: &[String]) -> (bool, bool) {
        let mut state = lock(&self.state);
        if !self.auto_transfer_enabled() || queued_users.is_empty() {
            state.warning_sent = false;
            return (false, false);
        }
        if owner_idle_s >= self.auto_idle_s {
            state.warning_sent = false;
            return (false, true);
        }
        if owner_idle_s >= (self.auto_idle_s - 10.0).max(0.0) && !state.warning_sent {
            state.warning_sent = true;
            return (true, false);
        }
        (false, false)
    }

    /// Clear the warning latch (the owner is active).
    pub fn reset_warning(&self) {
        lock(&self.state).warning_sent = false;
    }

    /// Build a `control_transfer`, draining the target's queue: replay mode
    /// sends the raw keys, display mode the display form.
    pub fn build_transfer_message(
        &self,
        from_user: &str,
        to_user: &str,
        reason: TransferReason,
    ) -> Message {
        let raw = self.flush_queue(to_user);
        let queued = if self.queue_mode == QueueMode::Replay {
            raw
        } else {
            encode_keys_display(&raw)
        };
        make_control_transfer(from_user, to_user, reason, &queued)
    }

    #[cfg(test)]
    pub(super) fn warning_sent(&self) -> bool {
        lock(&self.state).warning_sent
    }

    #[cfg(test)]
    pub(super) fn latch_warning(&self) {
        lock(&self.state).warning_sent = true;
    }
}
