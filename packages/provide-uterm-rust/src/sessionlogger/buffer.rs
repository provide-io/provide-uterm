// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The entries waiting for the store, and the byte quota.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use super::{lock, now, warn, Result, SessionLogError, MAX_BUFFERED_BYTES, MAX_BUFFERED_EVENTS};
use crate::recording::{py_json_size, Event, Store, MAX_LINE_BYTES};

#[derive(Default)]
struct State {
    session_id: Option<String>,
    context: Map<String, Value>,
    entries: Vec<Event>,
    /// Entries and bytes not yet accepted by the store: those above, and
    /// those a flush is handing over.
    held: usize,
    held_bytes: usize,
}

/// Shared by the logger and its periodic flush.
pub(super) struct Buffer {
    store: Arc<dyn Store>,
    max_bytes: u64,
    batch_size: usize,
    state: Mutex<State>,
    /// Held across a store call, so that batches are written in order. Never
    /// taken while `state` is held.
    writing: Mutex<()>,
    /// Outside `state`, so that a full recording costs its callers nothing.
    bytes_written: AtomicU64,
    quota_warned: AtomicBool,
}

impl Buffer {
    pub(super) fn new(store: Arc<dyn Store>, max_bytes: u64, batch_size: usize) -> Self {
        Self {
            store,
            max_bytes,
            batch_size,
            state: Mutex::default(),
            writing: Mutex::new(()),
            bytes_written: AtomicU64::new(0),
            quota_warned: AtomicBool::new(false),
        }
    }

    /// Opens the recording and counts what is already in it.
    pub(super) fn start(&self, session_id: &str, metadata: &Map<String, Value>) -> Result<()> {
        let _writing = lock(&self.writing);
        lock(&self.state).session_id = Some(session_id.to_owned());
        self.store.start_session(session_id, metadata)?;
        let meta = self.store.recording_meta(session_id)?;
        self.bytes_written.store(meta.size_bytes, Ordering::Release);
        Ok(())
    }

    pub(super) fn stop(&self) -> Result<()> {
        self.flush()?;
        let _writing = lock(&self.writing);
        let session_id = lock(&self.state).session_id.clone();
        if let Some(session_id) = session_id {
            self.store.end_session(&session_id)?;
        }
        Ok(())
    }

    pub(super) fn set_context(&self, context: Map<String, Value>) {
        lock(&self.state).context = context;
    }

    pub(super) fn quota_reached(&self) -> bool {
        self.max_bytes > 0 && self.bytes_written.load(Ordering::Acquire) >= self.max_bytes
    }

    /// [`Self::quota_reached`], warning the first time it is. Asked before
    /// anything is redacted, so an entry that will be dropped costs nothing.
    pub(super) fn quota_spent(&self) -> bool {
        let spent = self.quota_reached();
        if spent && !self.quota_warned.swap(true, Ordering::AcqRel) {
            warn("session_logger_quota_reached: further writes suppressed");
        }
        spent
    }

    /// Buffers one entry; true when it completes a batch.
    pub(super) fn push(&self, event: &str, data: Value) -> Result<bool> {
        let mut state = lock(&self.state);
        // Again, under the lock: another task may just have spent it.
        if self.quota_spent() {
            return Ok(false);
        }
        let mut record = Event::new();
        record.insert("ts".to_owned(), now().into());
        record.insert("event".to_owned(), event.into());
        record.insert("data".to_owned(), data);
        if let Some(session_id) = &state.session_id {
            record.insert("session_id".to_owned(), session_id.as_str().into());
        }
        if !state.context.is_empty() {
            record.insert("ctx".to_owned(), Value::Object(state.context.clone()));
        }
        // Counted as the reference counts it, `len(json.dumps(record)) + 1`,
        // so the quota runs out at the same entry.
        let record = Value::Object(record);
        let size = py_json_size(&record).saturating_add(1);
        let Value::Object(record) = record else {
            return Ok(false);
        };
        if size > MAX_LINE_BYTES {
            // The store would refuse it, and every batch it was in.
            return Err(SessionLogError::EntryTooLarge { size });
        }
        let held_bytes = state.held_bytes.saturating_add(size);
        if state.held >= MAX_BUFFERED_EVENTS || held_bytes > MAX_BUFFERED_BYTES {
            return Err(SessionLogError::BufferFull);
        }
        state.entries.push(record);
        state.held += 1;
        state.held_bytes = held_bytes;
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        self.bytes_written.fetch_add(size, Ordering::AcqRel);
        Ok(state.entries.len() >= self.batch_size)
    }

    /// Hands the buffered entries to the store, or keeps them if it fails.
    pub(super) fn flush(&self) -> Result<()> {
        let _writing = lock(&self.writing);
        let (session_id, batch, held_bytes) = {
            let mut state = lock(&self.state);
            let Some(session_id) = state.session_id.clone() else {
                return Ok(());
            };
            if state.entries.is_empty() {
                return Ok(());
            }
            let batch = std::mem::take(&mut state.entries);
            (session_id, batch, state.held_bytes)
        };
        let written = self.store.append_events(&session_id, &batch);
        let mut state = lock(&self.state);
        if let Err(error) = written {
            let later = std::mem::replace(&mut state.entries, batch);
            state.entries.extend(later);
            return Err(error.into());
        }
        state.held = state.held.saturating_sub(batch.len());
        state.held_bytes = state.held_bytes.saturating_sub(held_bytes);
        Ok(())
    }

    pub(super) fn note_failed_flush(&self, error: &SessionLogError) {
        let session_id = lock(&self.state).session_id.clone().unwrap_or_default();
        warn(&format!(
            "session_logger_periodic_flush_failed session_id={session_id} error={error}"
        ));
    }

    /// Records under `session_id` without a `log_start`, whose size varies.
    #[cfg(test)]
    pub(super) fn adopt(&self, session_id: &str) {
        lock(&self.state).session_id = Some(session_id.to_owned());
    }

    #[cfg(test)]
    pub(super) fn set_bytes_written(&self, bytes: u64) {
        self.bytes_written.store(bytes, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn has_warned(&self) -> bool {
        self.quota_warned.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn held(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.held, state.held_bytes)
    }
}
