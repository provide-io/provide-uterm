// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Recording-store backends for terminal session capture.
//!
//! Port of `provide.uterm.recording` / the Go `recording` package: the
//! [`Store`] trait plus [`LocalFileStore`] (JSONL files), [`InMemoryStore`]
//! (ephemeral) and [`NullStore`] (no-op).
//!
//! A session id can be reused by a later, unrelated session, so a store never
//! lets one session instance read another's entries: [`Store::start_session`]
//! continues the recording held for the id only when `metadata["instance"]`
//! names the instance that started it, and otherwise begins afresh.

mod file;
mod memory;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::pycompat::{dumps, DumpsOptions};

pub use file::{retired_name, LocalFileStore};
pub use memory::{InMemoryStore, NullStore};

/// One recording entry: at minimum `ts`, `event` and `data`.
pub type Event = Map<String, Value>;

/// The `start_session` metadata key naming the session instance a recording
/// belongs to.
pub const INSTANCE_KEY: &str = "instance";

/// Page size a query limit of zero selects.
pub const DEFAULT_LIMIT: usize = 200;
/// Largest page a query returns.
pub const MAX_LIMIT: usize = 500;
/// Longest session id, in UTF-8 bytes, the file store accepts.
pub const MAX_SESSION_ID_BYTES: usize = 200;
/// Longest JSONL line written or read.
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Most session files the file store holds open at once.
pub const MAX_OPEN_SESSIONS: usize = 4096;
/// Most events the in-memory store holds for one session by default.
pub const MAX_MEMORY_EVENTS: usize = 1 << 20;

/// Errors from a recording store.
#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    /// The session id does not match `^[\w\-]+$` or is too long.
    #[error("session_id must match ^[\\w\\-]+$ and be at most {MAX_SESSION_ID_BYTES} bytes")]
    InvalidSessionId,
    /// An underlying I/O failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The recording sink could not be opened.
    #[error(transparent)]
    Sink(#[from] crate::fileio::FileIoError),
    /// A JSONL line is longer than [`MAX_LINE_BYTES`].
    #[error("recording line exceeds {MAX_LINE_BYTES} bytes")]
    LineTooLong,
    /// A store limit was reached.
    #[error("recording store limit reached: {0}")]
    Full(&'static str),
}

/// Result of a store operation.
pub type Result<T> = std::result::Result<T, RecordingError>;

/// What a recording's metadata says about a local file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MetaPath {
    /// The store has no files; `path` is not reported at all.
    #[default]
    Unsupported,
    /// A file-backed store with no file for the session (`"path": null`).
    Missing,
    /// The session's recording file.
    File(PathBuf),
}

/// Describes a recording, serialised as the reference's stores return it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    /// The session asked about.
    pub session_id: String,
    /// Whether anything is recorded.
    pub exists: bool,
    /// Size of the recording in bytes.
    pub size_bytes: u64,
    /// The local file, for stores that have one.
    pub path: MetaPath,
}

impl Meta {
    /// The metadata as the JSON object the reference's store returns.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("session_id".to_owned(), self.session_id.clone().into());
        map.insert("exists".to_owned(), self.exists.into());
        match &self.path {
            MetaPath::Unsupported => {}
            MetaPath::Missing => {
                map.insert("path".to_owned(), Value::Null);
            }
            MetaPath::File(path) => {
                map.insert("path".to_owned(), path.to_string_lossy().into());
            }
        }
        map.insert("size_bytes".to_owned(), self.size_bytes.into());
        Value::Object(map)
    }
}

impl Serialize for Meta {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

/// Selects entries from a recording.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Page size, clamped to `1..=500`; zero selects 200.
    pub limit: i64,
    /// `None` returns the last `limit` matching events; otherwise this many
    /// matching events are skipped from the start (negative skips nothing).
    pub offset: Option<i64>,
    /// Keep only events of this type; `None` or empty keeps all.
    pub event: Option<String>,
}

impl Query {
    pub(crate) fn page_size(&self) -> usize {
        normalize_limit(self.limit)
    }

    pub(crate) fn skip(&self) -> Option<usize> {
        self.offset
            .map(|o| usize::try_from(o.max(0)).unwrap_or(usize::MAX))
    }

    pub(crate) fn matches(&self, item: &Event) -> bool {
        match self.event.as_deref() {
            None | Some("") => true,
            Some(want) => item.get("event").and_then(Value::as_str) == Some(want),
        }
    }
}

/// Clamps a query limit to `1..=500`, treating zero as 200.
#[must_use]
pub fn normalize_limit(limit: i64) -> usize {
    if limit == 0 {
        return DEFAULT_LIMIT;
    }
    usize::try_from(limit.max(1)).map_or(MAX_LIMIT, |l| l.min(MAX_LIMIT))
}

/// `len(json.dumps(value))` as `CPython` writes it by default, the figure the
/// reference's byte quotas and `size_bytes` are measured in.
#[must_use]
pub fn py_json_size(value: &Value) -> usize {
    // ensure_ascii output is pure ASCII: bytes and characters coincide.
    dumps(value, &DumpsOptions::PYTHON_DEFAULT).len()
}

/// The instance `start_session` metadata names, or `None`.
#[must_use]
pub fn instance(metadata: &Map<String, Value>) -> Option<&str> {
    metadata
        .get(INSTANCE_KEY)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Persists and retrieves session recordings. The lifecycle is
/// `start_session`, `append_events` (repeatedly), `end_session`; queries may be
/// called at any time.
pub trait Store: Send + Sync {
    /// Starts (or, for the same instance, continues) a session's recording.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] if the recording cannot be opened or written.
    fn start_session(&self, session_id: &str, metadata: &Map<String, Value>) -> Result<()>;

    /// Appends a batch of events.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] if the events cannot be stored.
    fn append_events(&self, session_id: &str, events: &[Event]) -> Result<()>;

    /// Finalises the recording.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] if the closing entry cannot be written.
    fn end_session(&self, session_id: &str) -> Result<()>;

    /// Reports whether a recording exists and how big it is.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] for an id the store cannot hold.
    fn recording_meta(&self, session_id: &str) -> Result<Meta>;

    /// Returns a page of entries.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] if the recording cannot be read.
    fn get_entries(&self, session_id: &str, query: &Query) -> Result<Vec<Event>>;

    /// The recording's local file, if the store has one and it exists.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] for an id the store cannot hold.
    fn get_path(&self, _session_id: &str) -> Result<Option<PathBuf>> {
        Ok(None)
    }

    /// After this nothing is served for the id until a new recording starts.
    /// A store that cannot do that keeps only the `start_session` instance
    /// rule, which is what the default does.
    ///
    /// # Errors
    ///
    /// [`RecordingError`] if the old recording cannot be moved aside.
    fn retire_session(&self, _session_id: &str) -> Result<()> {
        Ok(())
    }
}

/// Retires a session's recording when the store can (see
/// [`Store::retire_session`]). Called when a session is deleted, and before
/// one is created.
///
/// # Errors
///
/// As [`Store::retire_session`].
pub fn retire(store: &dyn Store, session_id: &str) -> Result<()> {
    store.retire_session(session_id)
}

pub(crate) fn lifecycle_event(name: &str, session_id: &str, data: Map<String, Value>) -> Event {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let mut event = Event::new();
    event.insert("ts".to_owned(), Value::from(ts));
    event.insert("event".to_owned(), Value::from(name));
    event.insert("data".to_owned(), Value::Object(data));
    event.insert("session_id".to_owned(), Value::from(session_id));
    event
}

#[cfg(test)]
mod tests;
