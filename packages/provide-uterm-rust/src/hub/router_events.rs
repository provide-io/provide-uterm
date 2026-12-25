// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The per-worker event ring (Go `hub/router.go`).

use std::sync::Arc;

use serde_json::{json, Value};

use super::encode::object;
use super::eventbus::Event;
use super::models::WorkerTermState;
use super::resthelpers::extract_prompt_id;
use super::socket::WorkerConn;
use super::termhub::TermHub;

/// Most events one read returns.
const MAX_RECENT_EVENTS: usize = 500;

fn make_event(seq: u64, ts: f64, event_type: &str, data: Event) -> Event {
    let data = Value::Object(data);
    object(json!({"seq": seq, "ts": ts, "type": event_type, "data": data}))
}

impl TermHub {
    /// Adds an event to the ring of `worker_id` and publishes it, returning it
    /// as stored: terminal content redacted and `term` data cut to
    /// `max_event_data_chars`. For an unknown worker nothing is stored and
    /// `seq` is 0.
    #[allow(clippy::must_use_candidate)] // called for its effect as well
    pub fn append_event(&self, worker_id: &str, event_type: &str, data: Event) -> Arc<Event> {
        let mut payload = self.redact_event_payload(event_type, data);
        if event_type == "term" {
            if let Some(Value::String(text)) = payload.get_mut("data") {
                let max_chars = self.config().max_event_data_chars;
                if let Some((end, _)) = text.char_indices().nth(max_chars) {
                    text.truncate(end);
                }
            }
        }
        let ts = self.wall();
        let maxlen = self.config().event_deque_maxlen;
        let event = {
            let mut state = self.registry.lock();
            let Some(st) = state.workers.get_mut(worker_id) else {
                return Arc::new(make_event(0, ts, event_type, payload));
            };
            st.event_seq = st.event_seq.saturating_add(1);
            let event = Arc::new(make_event(st.event_seq, ts, event_type, payload));
            st.push_event(Arc::clone(&event), maxlen);
            event
        };
        self.publish(worker_id, &event);
        event
    }

    fn publish(&self, worker_id: &str, event: &Event) {
        if let Some(bus) = self.event_bus() {
            bus.enqueue(worker_id, event);
        }
    }

    /// Stores a worker's snapshot, exact, and appends the matching redacted
    /// event in the same step. Returns the snapshot with its `event_seq`, for
    /// [`broadcast_snapshot`](Self::broadcast_snapshot).
    ///
    /// `None` means `worker` no longer is the worker's connection, so its screen
    /// is out of date and nothing was stored.
    pub fn commit_snapshot_event(
        &self,
        worker_id: &str,
        snapshot: &Event,
        worker: &WorkerConn,
    ) -> Option<Arc<Event>> {
        let frame_type = snapshot
            .get("type")
            .cloned()
            .unwrap_or_else(|| Value::from("snapshot"));
        let mut data = snapshot.clone();
        data.shift_remove("type");
        data.insert(
            "prompt_id".to_owned(),
            extract_prompt_id(Some(snapshot)).map_or(Value::Null, Value::from),
        );
        let mut data = self.redact_event_payload("snapshot", data);
        data.insert("type".to_owned(), frame_type);
        let mut committed = snapshot.clone();
        let ts = self.wall();
        let maxlen = self.config().event_deque_maxlen;
        let stored = {
            let mut state = self.registry.lock();
            state
                .workers
                .get_mut(worker_id)
                .filter(|st| st.worker_ws.as_ref() == Some(worker))
                .map(|st| {
                    st.event_seq = st.event_seq.saturating_add(1);
                    let seq = Value::from(st.event_seq);
                    committed.insert("event_seq".to_owned(), seq.clone());
                    data.insert("event_seq".to_owned(), seq);
                    let committed = Arc::new(committed);
                    let event = Arc::new(make_event(st.event_seq, ts, "snapshot", data));
                    st.last_snapshot = Some(Arc::clone(&committed));
                    st.push_event(Arc::clone(&event), maxlen);
                    (committed, event)
                })
        };
        let Some((committed, event)) = stored else {
            Self::log().warn(&format!("snapshot_commit_dropped worker_id={worker_id}"));
            self.metric("snapshot_commit_dropped", 1);
            return None;
        };
        self.publish(worker_id, &event);
        Some(committed)
    }

    /// The newest events of `worker_id`, oldest first; at least 1 and at most
    /// 500 of them.
    #[must_use]
    pub fn get_recent_events(&self, worker_id: &str, limit: usize) -> Vec<Arc<Event>> {
        let limit = limit.clamp(1, MAX_RECENT_EVENTS);
        let state = self.registry.lock();
        state.workers.get(worker_id).map_or_else(Vec::new, |st| {
            let skip = st.events.len().saturating_sub(limit);
            st.events.iter().skip(skip).cloned().collect()
        })
    }
}

/// Whether `st` still shows the snapshot committed as `event_seq` by `worker`.
pub(super) fn is_current_snapshot(
    st: &WorkerTermState,
    worker: &WorkerConn,
    event_seq: Option<&Value>,
) -> bool {
    st.worker_ws.as_ref() == Some(worker)
        && event_seq.is_some()
        && st.last_snapshot.as_ref().and_then(|s| s.get("event_seq")) == event_seq
}
