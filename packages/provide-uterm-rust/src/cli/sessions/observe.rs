// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a session shows: its screen, its events and notes on them.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};

use super::entry::Entry;
use super::worker::screen_of;
use super::Inner;
use crate::hub::{EventBusError, PolicyGateError, Until, WatchError};
use crate::server::{RegistryError, RegistryResult, SessionAnnotation, SessionStatus, WatchParams};

type Object = Map<String, Value>;

const WATCH_TIMEOUT_MS: std::ops::RangeInclusive<u64> = 100..=30_000;
const DEFAULT_WATCH_TIMEOUT_MS: u64 = 5000;
const MAX_WATCH_EVENTS: usize = 200;
const DEFAULT_WATCH_EVENTS: usize = 50;

/// `value`, or `default` when there is none.
fn or_default<T: Default + PartialEq>(value: T, default: T) -> T {
    if value == T::default() {
        default
    } else {
        value
    }
}

/// What the connector says about itself.
pub(super) fn analyze(entry: &Entry) -> Object {
    let analysis = entry.connector().map_or_else(
        || "connector offline".to_owned(),
        |connector| connector.analysis(),
    );
    Object::from_iter([
        ("session_id".to_owned(), entry.id.as_str().into()),
        ("analysis".to_owned(), analysis.into()),
    ])
}

impl Inner {
    /// Clears a session's screen and has its viewers sent the empty one.
    pub(super) fn clear(&self, entry: &Entry) -> SessionStatus {
        if let Some(connector) = entry.connector() {
            connector.clear();
            let worker = entry.with(|state| {
                let link = state.runtime.as_ref()?.link.as_ref()?;
                Some(Arc::clone(&link.worker))
            });
            if let Some(worker) = worker {
                worker.repaint();
            }
        }
        self.status(entry)
    }

    /// The screen of a session that is up, else the last one the hub was sent,
    /// which is all there is of a session behind a tunnel.
    pub(super) async fn last_snapshot(&self, entry: &Entry) -> RegistryResult<Option<Object>> {
        let now = self.parts.clock.wall();
        let running = entry.connector().filter(|c| c.session().is_some());
        if let Some(screen) = running.and_then(|connector| screen_of(&*connector)) {
            return Ok(Some(stamped(live_frame(screen, now), now, "fresh")));
        }
        let hub = &self.parts.hub;
        let last = hub
            .get_last_snapshot(&entry.id, None)
            .await
            .map_err(|error| RegistryError::Internal(error.to_string()))?;
        Ok(last.map(|snapshot| stamped(snapshot, now, "cache")))
    }

    /// Waits until there are enough events, the time is up, or the session has
    /// left the hub.
    pub(super) async fn watch_events(
        &self,
        session_id: &str,
        params: WatchParams,
    ) -> RegistryResult<Object> {
        let timeout = or_default(params.timeout_ms, DEFAULT_WATCH_TIMEOUT_MS)
            .clamp(*WATCH_TIMEOUT_MS.start(), *WATCH_TIMEOUT_MS.end());
        let wanted = or_default(params.max_events, DEFAULT_WATCH_EVENTS).min(MAX_WATCH_EVENTS);
        let hub = &self.parts.hub;
        let Some(bus) = hub.event_bus() else {
            let recent = hub.get_recent_events(session_id, wanted);
            let mut recent: Vec<_> = recent.into_iter().map(Arc::unwrap_or_clone).collect();
            if let Some(reader) = &params.reader {
                let shown = hub.redact_events_for_recipient(session_id, recent, reader);
                recent = shown.await?;
            }
            let recent = recent.into_iter().map(Value::Object);
            return Ok(answer(session_id, recent.collect(), 0, false));
        };
        let types: Vec<&str> = params.event_types.iter().map(String::as_str).collect();
        let types = (!types.is_empty()).then_some(types.as_slice());
        let pattern = params.pattern.as_deref().filter(|p| !p.is_empty());
        let events = hub
            .read_events(
                bus,
                session_id,
                types,
                pattern,
                params.reader.as_ref(),
                Until::WorkerGone,
            )
            .await
            .map_err(|error| match error {
                WatchError::Bus(EventBusError::TooManySubscribers { .. }) => {
                    RegistryError::TooManyWatchers
                }
                WatchError::Bus(error @ EventBusError::Pattern(_)) => {
                    RegistryError::Invalid(error.to_string())
                }
                WatchError::Policy(error) => error.into(),
            })?;
        let mut collected = Vec::new();
        let collect = async {
            while collected.len() < wanted {
                let Some(event) = events.recv().await else {
                    break;
                };
                if let Some(event) = events.show(event).await? {
                    collected.push(Value::Object(event));
                }
            }
            Ok(())
        };
        let ended = tokio::time::timeout(Duration::from_millis(timeout), collect).await;
        let timed_out = ended.is_err();
        ended.unwrap_or(Ok::<_, PolicyGateError>(()))?;
        Ok(answer(session_id, collected, events.dropped(), timed_out))
    }

    /// Writes a note into the session's recording and among its events.
    pub(super) fn annotate(
        &self,
        entry: &Entry,
        annotation: &SessionAnnotation,
    ) -> RegistryResult<(f64, u64)> {
        // What is not running records nothing.
        let running = entry.connector().is_some();
        if let Some(recorder) = entry.recorder.as_ref().filter(|_| running) {
            recorder
                .record_annotation(annotation.data())
                .map_err(|error| RegistryError::Internal(error.to_string()))?;
        }
        let hub = &self.parts.hub;
        let event = hub.append_event(&entry.id, "annotation", annotation.data());
        let seq = event.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let ts = event.get("ts").and_then(Value::as_f64);
        Ok((ts.unwrap_or_else(|| self.parts.clock.wall()), seq))
    }
}

/// A connector's screen as the `snapshot` frame a viewer would be sent.
fn live_frame(mut screen: Object, now: f64) -> Object {
    // Raw output, which no redaction of the screen would reach.
    screen.shift_remove("raw_tail");
    screen.shift_remove("captured_at");
    screen.shift_remove("term");
    screen.entry("prompt_detected").or_insert(Value::Null);
    screen.insert("type".to_owned(), "snapshot".into());
    screen.insert("ts".to_owned(), now.into());
    screen
}

/// `snapshot` with how old it is: a session that is idle and one whose worker
/// is gone show the same screen.
fn stamped(mut snapshot: Object, now: f64, source: &str) -> Object {
    let ts = snapshot.get("ts").and_then(Value::as_f64);
    let age = ts.filter(|ts| *ts > 0.0).map(|ts| {
        // A worker whose clock is ahead has sent it just now.
        let age = Duration::try_from_secs_f64((now - ts).max(0.0));
        u64::try_from(age.unwrap_or(Duration::MAX).as_millis()).unwrap_or(u64::MAX)
    });
    snapshot.insert("snapshot_age_ms".to_owned(), age.into());
    snapshot.insert("snapshot_source".to_owned(), source.into());
    snapshot.insert("snapshot_requested".to_owned(), false.into());
    snapshot
}

fn answer(session_id: &str, events: Vec<Value>, dropped: u64, timed_out: bool) -> Object {
    Object::from_iter([
        ("session_id".to_owned(), session_id.into()),
        ("events".to_owned(), Value::Array(events)),
        ("dropped_count".to_owned(), dropped.into()),
        ("timed_out".to_owned(), timed_out.into()),
    ])
}
