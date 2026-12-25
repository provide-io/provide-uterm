// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input buffers, activity and callbacks (Go `hub/store.go`).

use std::panic::{catch_unwind, AssertUnwindSafe};

use super::models::WorkerTermState;
use super::socket::BrowserConn;
use super::termhub::TermHub;

/// Longest REST lease, in seconds. As long as an idle WebSocket stays open,
/// so an operator's hold outlives neither.
const MAX_LEASE_S: u32 = 14_400;

/// Clamps a REST lease to 1 to 14 400 seconds.
#[must_use]
pub fn clamp_lease(seconds: i64) -> u32 {
    u32::try_from(seconds.clamp(1, i64::from(MAX_LEASE_S))).unwrap_or(1)
}

/// Adds `data` to `line` and takes the whole buffer once it contains a line
/// ending. A buffer that would exceed `max_chars` is thrown away, newline or
/// not.
pub(super) fn buffer_line(line: &mut String, data: &str, max_chars: usize) -> Option<String> {
    let mut buffered = std::mem::take(line);
    buffered.push_str(data);
    if longer_than(&buffered, max_chars) {
        return None;
    }
    if buffered.contains(['\r', '\n']) {
        return Some(buffered);
    }
    *line = buffered;
    None
}

/// Whether `text` has more than `max_chars` characters.
pub(super) fn longer_than(text: &str, max_chars: usize) -> bool {
    text.len() > max_chars && text.chars().nth(max_chars).is_some()
}

impl TermHub {
    /// Accumulates typed input and returns it once a line ending arrives. A
    /// buffer past `max_buffer_chars` is discarded, as is input of a
    /// browser that is not registered.
    #[must_use]
    pub fn buffer_and_get_command(&self, ws: &BrowserConn, data: &str) -> Option<String> {
        let max_chars = self.config().max_buffer_chars;
        let mut state = self.registry.lock();
        let record = state.browsers.get_mut(ws)?;
        buffer_line(&mut record.line, data, max_chars)
    }

    /// Whether `ws` has typed part of a line.
    pub(super) fn has_partial_line(&self, ws: &BrowserConn) -> bool {
        let state = self.registry.lock();
        state.browsers.get(ws).is_some_and(|r| !r.line.is_empty())
    }

    /// Notes that something happened on `worker_id`.
    pub fn touch_activity(&self, worker_id: &str) {
        let now = self.monotonic();
        if let Some(st) = self.registry.lock().workers.get_mut(worker_id) {
            st.last_activity_at = now;
        }
    }

    /// The worker's state, created empty when it does not exist.
    #[allow(clippy::must_use_candidate)] // called for its effect as well
    pub fn get_or_create(&self, worker_id: &str) -> WorkerTermState {
        self.registry
            .set_default(worker_id, WorkerTermState::new(self.monotonic()))
    }

    /// Reports a metric. A panicking callback is logged.
    pub fn metric(&self, name: &str, value: u64) {
        let Some(callback) = &self.config().on_metric else {
            return;
        };
        if catch_unwind(AssertUnwindSafe(|| callback(name, value))).is_err() {
            Self::log().warn(&format!("metric_callback_failed metric={name}"));
        }
    }

    /// Reports that a hijack started or ended. A failing callback is logged.
    pub fn notify_hijack_changed(&self, worker_id: &str, enabled: bool, owner: Option<&str>) {
        let Some(callback) = &self.config().on_hijack_changed else {
            return;
        };
        let error = match catch_unwind(AssertUnwindSafe(|| callback(worker_id, enabled, owner))) {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error.to_string(),
            Err(_) => "panicked".to_owned(),
        };
        Self::log().warn(&format!(
            "on_hijack_changed_failed worker_id={worker_id} error={error}"
        ));
    }
}
