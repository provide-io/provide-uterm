// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The in-memory and no-op stores.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

use super::{
    instance, lifecycle_event, py_json_size, Event, Meta, Query, RecordingError, Result, Store,
    MAX_MEMORY_EVENTS,
};

#[derive(Debug, Default)]
struct Recording {
    /// The instance that started it; `None` when started without one, or never
    /// started at all.
    instance: Option<String>,
    events: Vec<Event>,
}

/// Keeps every event in memory: a reference for custom stores, and for tests.
/// Data is lost when the process exits.
#[derive(Debug)]
pub struct InMemoryStore {
    max_events: usize,
    sessions: Mutex<HashMap<String, Recording>>,
}

impl Default for InMemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryStore {
    /// An empty store holding at most [`MAX_MEMORY_EVENTS`] per session.
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_events(MAX_MEMORY_EVENTS)
    }

    /// An empty store with its own per-session event cap.
    #[must_use]
    pub fn with_max_events(max_events: usize) -> Self {
        Self {
            max_events,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Recording>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, recording: &mut Recording, events: &[Event]) -> Result<()> {
        if events.len() > self.max_events.saturating_sub(recording.events.len()) {
            return Err(RecordingError::Full("events per session"));
        }
        recording.events.extend_from_slice(events);
        Ok(())
    }
}

impl Store for InMemoryStore {
    fn start_session(&self, session_id: &str, metadata: &Map<String, Value>) -> Result<()> {
        let mut sessions = self.sessions();
        let recording = sessions.entry(session_id.to_owned()).or_default();
        let owner = instance(metadata);
        if owner.is_none() || recording.instance.as_deref() != owner {
            recording.events.clear();
        }
        recording.instance = owner.map(str::to_owned);
        self.push(
            recording,
            &[lifecycle_event("log_start", session_id, metadata.clone())],
        )
    }

    fn append_events(&self, session_id: &str, events: &[Event]) -> Result<()> {
        let mut sessions = self.sessions();
        self.push(sessions.entry(session_id.to_owned()).or_default(), events)
    }

    fn retire_session(&self, session_id: &str) -> Result<()> {
        self.sessions().remove(session_id);
        Ok(())
    }

    fn end_session(&self, session_id: &str) -> Result<()> {
        let mut sessions = self.sessions();
        self.push(
            sessions.entry(session_id.to_owned()).or_default(),
            &[lifecycle_event("log_stop", session_id, Map::new())],
        )
    }

    fn recording_meta(&self, session_id: &str) -> Result<Meta> {
        let sessions = self.sessions();
        let events = sessions.get(session_id).map_or(&[][..], |r| &r.events);
        // Measured as the reference measures it, len(json.dumps(e)) + 1: a
        // logger starts its byte quota from this figure.
        let size: usize = events
            .iter()
            .map(|e| py_json_size(&Value::Object(e.clone())).saturating_add(1))
            .fold(0, usize::saturating_add);
        Ok(Meta {
            session_id: session_id.to_owned(),
            exists: !events.is_empty(),
            size_bytes: u64::try_from(size).unwrap_or(u64::MAX),
            ..Meta::default()
        })
    }

    fn get_entries(&self, session_id: &str, query: &Query) -> Result<Vec<Event>> {
        let sessions = self.sessions();
        let Some(recording) = sessions.get(session_id) else {
            return Ok(Vec::new());
        };
        let matching = || recording.events.iter().filter(|e| query.matches(e));
        let limit = query.page_size();
        let start = query
            .skip()
            .unwrap_or_else(|| matching().count().saturating_sub(limit));
        Ok(matching().skip(start).take(limit).cloned().collect())
    }
}

/// Discards all writes and returns empty results, for when recording is off.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullStore;

impl Store for NullStore {
    fn start_session(&self, _: &str, _: &Map<String, Value>) -> Result<()> {
        Ok(())
    }

    fn append_events(&self, _: &str, _: &[Event]) -> Result<()> {
        Ok(())
    }

    fn end_session(&self, _: &str) -> Result<()> {
        Ok(())
    }

    fn recording_meta(&self, session_id: &str) -> Result<Meta> {
        Ok(Meta {
            session_id: session_id.to_owned(),
            ..Meta::default()
        })
    }

    fn get_entries(&self, _: &str, _: &Query) -> Result<Vec<Event>> {
        Ok(Vec::new())
    }
}
