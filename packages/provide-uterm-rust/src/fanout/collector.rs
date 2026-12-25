// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What one member answers.

use std::time::Duration;

use serde_json::Value;
use tokio::time::{timeout_at, Instant};

use crate::hub::{Delivery, EventBus, EventBusError, Subscription};

/// Bytes of a member's answer that are kept: the newest.
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Longest wait for a member's answer, whatever the caller asks for.
pub const MAX_COLLECT_MS: i64 = 10 * 60 * 1000;

/// An answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Collected {
    /// The terminal output, or the last screen from a connector that only
    /// sends screens.
    pub output: String,
    /// How long it took.
    pub elapsed_ms: u64,
    /// The member had more to say when its time ran out.
    pub cut_short: bool,
}

/// A subscription to one member's output, opened before the member is given
/// any input. Dropping it unsubscribes.
#[derive(Debug)]
pub struct Capture(Option<Subscription>);

fn millis(value: i64) -> Duration {
    Duration::from_millis(u64::try_from(value.clamp(0, MAX_COLLECT_MS)).unwrap_or(0))
}

/// Drops the oldest bytes over [`MAX_OUTPUT_BYTES`], and any character cut in
/// half.
fn keep_newest(text: &mut String) {
    let mut cut = text.len().saturating_sub(MAX_OUTPUT_BYTES);
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

impl Capture {
    /// Subscribes to a member's output. Without a bus there is none to
    /// collect.
    ///
    /// # Errors
    ///
    /// The member has too many subscribers.
    pub fn open(bus: Option<&EventBus>, worker_id: &str) -> Result<Self, EventBusError> {
        bus.map(|bus| bus.watch(worker_id, Some(&["term", "snapshot"]), None))
            .transpose()
            .map(Self)
    }

    /// Reads until the member is silent for `quiesce_ms`, `max_ms` have
    /// passed, or it disconnects.
    pub async fn collect(self, quiesce_ms: i64, max_ms: i64) -> Collected {
        let Some(sub) = &self.0 else {
            return Collected::default();
        };
        let start = Instant::now();
        let (quiesce, deadline) = (millis(quiesce_ms), start + millis(max_ms));
        let mut term = String::new();
        let mut screen = String::new();
        while Instant::now() < deadline {
            let until = deadline.min(Instant::now() + quiesce);
            let Ok(Delivery::Event(event)) = timeout_at(until, sub.recv()).await else {
                break;
            };
            let text = |key| {
                event
                    .get("data")
                    .and_then(|data| data.get(key))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            };
            if event.get("type").and_then(Value::as_str) == Some("term") {
                term.push_str(text("data"));
                // Not on every chunk: trimming moves the whole text.
                if term.len() > 2 * MAX_OUTPUT_BYTES {
                    keep_newest(&mut term);
                }
            } else if !text("screen").is_empty() {
                text("screen").clone_into(&mut screen);
            }
        }
        let mut output = if term.is_empty() { screen } else { term };
        keep_newest(&mut output);
        Collected {
            output,
            elapsed_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
            // What is left tells, not which limit was hit: a member that
            // answered and went quiet leaves nothing behind.
            cut_short: sub.pending() > 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_output_is_kept_and_no_character_is_split() {
        let mut text = format!("\u{e9}{}", "x".repeat(MAX_OUTPUT_BYTES - 1));
        keep_newest(&mut text);
        assert_eq!(text, "x".repeat(MAX_OUTPUT_BYTES - 1));
        keep_newest(&mut text);
        assert_eq!(text.len(), MAX_OUTPUT_BYTES - 1);
    }

    #[test]
    fn waits_are_bounded() {
        assert_eq!(millis(-5), Duration::ZERO);
        assert_eq!(millis(40), Duration::from_millis(40));
        assert_eq!(millis(i64::MAX), Duration::from_secs(600));
    }
}
