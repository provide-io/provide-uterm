// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Waiting for a worker's screen to change (Go `hub/polling.go`).

use std::sync::Arc;

use serde_json::Value;

use super::errors::PromptRegexError;
use super::eventbus::Event;
use super::resthelpers::{compile_expect_regex, snapshot_matches};
use super::termhub::TermHub;
use crate::patterns::Flags;

/// Seconds between looks at the stored snapshot.
const SNAPSHOT_POLL_S: f64 = 0.08;
const MIN_GUARD_TIMEOUT_MS: u32 = 50;
const MIN_GUARD_INTERVAL_MS: u32 = 20;

/// How a wait for a prompt ended.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuardOutcome {
    /// Whether the expected prompt appeared.
    pub matched: bool,
    /// The last snapshot seen, unredacted.
    pub snapshot: Option<Arc<Event>>,
    /// Why not, for the client.
    pub reason: Option<String>,
}

fn timestamp(snapshot: &Event) -> f64 {
    snapshot.get("ts").and_then(Value::as_f64).unwrap_or(0.0)
}

/// Whether `snapshot` is newer than the event the caller already has, or,
/// without one, was taken after `requested_at`.
fn is_fresh(snapshot: &Event, requested_at: f64, after_event_seq: Option<u64>) -> bool {
    match (
        after_event_seq,
        snapshot.get("event_seq").and_then(Value::as_u64),
    ) {
        (Some(after), Some(seq)) => seq > after,
        _ => timestamp(snapshot) > requested_at,
    }
}

impl TermHub {
    fn stored_snapshot(&self, worker_id: &str) -> Option<Arc<Event>> {
        self.with_worker(worker_id, |st, _| st.last_snapshot.clone())?
    }

    /// Asks the worker for a snapshot and waits up to `timeout_ms` for one newer
    /// than `after_event_seq`, the last one the caller was given. Without it,
    /// for one taken after this call. It is unredacted.
    pub async fn wait_for_snapshot(
        &self,
        worker_id: &str,
        timeout_ms: u32,
        after_event_seq: Option<u64>,
    ) -> Option<Arc<Event>> {
        let requested_at = self.wall();
        let end = self.monotonic() + f64::from(timeout_ms) / 1000.0;
        self.request_snapshot(worker_id).await;
        loop {
            if !self.registry().contains(worker_id) {
                return None;
            }
            if let Some(snapshot) = self.stored_snapshot(worker_id) {
                if is_fresh(&snapshot, requested_at, after_event_seq) {
                    return Some(snapshot);
                }
            }
            if self.monotonic() >= end {
                break;
            }
            self.clock().sleep(SNAPSHOT_POLL_S).await;
        }
        Self::log().warn(&format!(
            "snapshot_wait_timeout worker_id={worker_id} timeout_ms={timeout_ms}"
        ));
        self.metric("snapshot_wait_timeout", 1);
        None
    }

    /// Waits until the screen shows the expected prompt id and matches the
    /// expected regex, looking every `poll_interval_ms` (at least 20) for up to
    /// `timeout_ms` (at least 50). Without any expectation it succeeds at once.
    pub async fn wait_for_guard(
        &self,
        worker_id: &str,
        expect_prompt_id: Option<&str>,
        expect_regex: Option<&str>,
        timeout_ms: u32,
        poll_interval_ms: u32,
    ) -> GuardOutcome {
        let regex = match compile_expect_regex(expect_regex, Flags::IGNORE_CASE | Flags::MULTI_LINE)
        {
            Ok(regex) => regex,
            Err(PromptRegexError { message, .. }) => {
                return GuardOutcome {
                    reason: Some(message),
                    ..GuardOutcome::default()
                }
            }
        };
        let expect_prompt_id = expect_prompt_id.filter(|id| !id.is_empty());
        if expect_prompt_id.is_none() && regex.is_none() {
            let snapshot = self.stored_snapshot(worker_id);
            self.request_snapshot(worker_id).await;
            return GuardOutcome {
                matched: true,
                snapshot,
                reason: None,
            };
        }
        let end = self.monotonic() + f64::from(timeout_ms.max(MIN_GUARD_TIMEOUT_MS)) / 1000.0;
        let interval = f64::from(poll_interval_ms.max(MIN_GUARD_INTERVAL_MS)) / 1000.0;
        let mut last_ts = 0.0;
        self.request_snapshot(worker_id).await;
        loop {
            let snapshot = self.stored_snapshot(worker_id);
            if snapshot_matches(snapshot.as_deref(), expect_prompt_id, regex.as_ref()) {
                return GuardOutcome {
                    matched: true,
                    snapshot,
                    reason: None,
                };
            }
            if self.monotonic() >= end {
                return GuardOutcome {
                    matched: false,
                    snapshot,
                    reason: Some("prompt_guard_not_satisfied".to_owned()),
                };
            }
            // Only nudge a worker that has sent nothing since the last look.
            let ts = snapshot.as_deref().map_or(0.0, timestamp);
            if ts <= last_ts {
                self.request_snapshot(worker_id).await;
            }
            last_ts = ts;
            self.clock().sleep(interval).await;
        }
    }
}
