// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control transfer and the non-owner keystroke queue (Python `_transfer.py`).

use std::collections::HashMap;
use std::sync::Mutex;

use super::lock;
use super::protocol::{
    encode_keys_display, make_control_transfer, Message, QUEUE_MODE_DISPLAY, QUEUE_MODE_REPLAY,
};

/// Cap, in characters, on each user's raw keystroke buffer.
pub const MAX_QUEUE_LENGTH: usize = 256;

#[derive(Debug, Default)]
struct State {
    queues: HashMap<String, String>,
    warning_sent: bool,
}

/// Computes transfer decisions and payloads; it does not own the input lease.
#[derive(Debug)]
pub struct TransferManager {
    auto_idle_s: f64,
    queue_mode: String,
    state: Mutex<State>,
}

impl TransferManager {
    /// `auto_idle_s <= 0` disables auto-transfer; an empty `queue_mode` means
    /// display.
    pub fn new(auto_idle_s: f64, queue_mode: &str) -> Self {
        let queue_mode = if queue_mode.is_empty() {
            QUEUE_MODE_DISPLAY
        } else {
            queue_mode
        };
        Self {
            auto_idle_s,
            queue_mode: queue_mode.to_owned(),
            state: Mutex::default(),
        }
    }

    /// Whether idle owners lose control automatically.
    pub fn auto_transfer_enabled(&self) -> bool {
        self.auto_idle_s > 0.0
    }

    /// The configured idle threshold in seconds.
    pub fn auto_idle_s(&self) -> f64 {
        self.auto_idle_s
    }

    /// The keystroke queue mode.
    pub fn queue_mode(&self) -> &str {
        &self.queue_mode
    }

    /// Buffer keystrokes, keeping the last [`MAX_QUEUE_LENGTH`] characters,
    /// and return the display string.
    pub fn queue_keystroke(&self, user_id: &str, raw_keys: &str) -> String {
        let mut state = lock(&self.state);
        let buffer = state.queues.entry(user_id.to_owned()).or_default();
        buffer.push_str(raw_keys);
        let excess = buffer.chars().count().saturating_sub(MAX_QUEUE_LENGTH);
        if let Some((cut, _)) = buffer.char_indices().nth(excess) {
            buffer.drain(..cut);
        }
        encode_keys_display(buffer)
    }

    /// Remove and return a user's raw buffer.
    pub fn flush_queue(&self, user_id: &str) -> String {
        lock(&self.state).queues.remove(user_id).unwrap_or_default()
    }

    /// Drop a user's buffer.
    pub fn clear_queue(&self, user_id: &str) {
        lock(&self.state).queues.remove(user_id);
    }

    /// The display form of a user's buffer.
    pub fn get_queue_display(&self, user_id: &str) -> String {
        lock(&self.state)
            .queues
            .get(user_id)
            .map(|raw| encode_keys_display(raw))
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
    pub fn build_transfer_message(&self, from_user: &str, to_user: &str, reason: &str) -> Message {
        let raw = self.flush_queue(to_user);
        let queued = if self.queue_mode == QUEUE_MODE_REPLAY {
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
