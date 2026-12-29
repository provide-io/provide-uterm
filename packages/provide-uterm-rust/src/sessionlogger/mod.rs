// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The JSONL session logger. Go package `sessionlogger`; reference
//! `provide.uterm.session_logger`.
//!
//! A [`SessionLogger`] turns what a session sends and shows into the entries
//! of a [`Store`], redacted, buffered and flushed in batches. Every entry is
//! at least `{"ts": ..., "event": ..., "data": {...}}`.
//!
//! Stores block (a file store syncs to disk), so they are only called off the
//! async runtime. A dropped future never loses or repeats an entry: a flush
//! that has begun runs to its end.

mod buffer;

#[cfg(test)]
mod tests;

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use thiserror::Error;
use tokio::task::JoinHandle;
use tokio::time::{interval_at, Instant, MissedTickBehavior};

use crate::recording::{RecordingError, Store, INSTANCE_KEY, MAX_LINE_BYTES};
use crate::redaction::{redact_structure, redact_text, Redactor, StructureOptions};
use crate::screen::{decode_cp437, encode_cp437};
use crate::session::Snapshot;
use buffer::Buffer;

/// Default cadence of the periodic flush.
pub const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_secs(5);
/// Longest flush cadence accepted.
pub const MAX_FLUSH_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Default number of buffered entries that triggers a flush.
pub const DEFAULT_BATCH_SIZE: usize = 100;
/// Largest batch size accepted.
pub const MAX_BATCH_SIZE: usize = 10_000;
/// Most entries held while the store is failing. The reference has no bound.
pub const MAX_BUFFERED_EVENTS: usize = 20_000;
/// Most bytes of entries held while the store is failing.
pub const MAX_BUFFERED_BYTES: usize = 64 * 1024 * 1024;

const LOGGER: &str = "uterm.sessionlogger";
/// What a masked send records in place of the credential.
const MASK: &str = "***";

/// Why an entry was not logged, or a session not started or stopped.
#[derive(Debug, Error)]
pub enum SessionLogError {
    /// The store refused or failed. Buffered entries are kept.
    #[error(transparent)]
    Store(#[from] RecordingError),
    /// An option is out of range.
    #[error("invalid {name}: {reason}")]
    InvalidOption {
        /// The option.
        name: &'static str,
        /// What it must be.
        reason: String,
    },
    /// The entry alone is longer than a store can hold on one line.
    #[error("log entry of {size} bytes exceeds the {MAX_LINE_BYTES}-byte line limit")]
    EntryTooLarge {
        /// Its length as JSON.
        size: usize,
    },
    /// The store has been failing for so long that the buffer is full. The
    /// entry is dropped; those buffered are kept.
    #[error("session log buffer is full; the recording store is not accepting entries")]
    BufferFull,
    /// The store call itself died.
    #[error("recording store call failed: {0}")]
    Task(String),
}

type Result<T> = std::result::Result<T, SessionLogError>;

/// A mode name other than `exclude` or `wire`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown control channel mode {0:?}")]
pub struct UnknownControlChannelMode(pub String);

/// Whether wire-level control-channel traffic is recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ControlChannelMode {
    /// Wire and control entries are dropped.
    #[default]
    Exclude,
    /// Raw wire chunks and decoded control frames are recorded.
    Wire,
}

impl ControlChannelMode {
    /// The mode's configuration name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exclude => "exclude",
            Self::Wire => "wire",
        }
    }
}

impl FromStr for ControlChannelMode {
    type Err = UnknownControlChannelMode;

    fn from_str(name: &str) -> std::result::Result<Self, Self::Err> {
        [Self::Exclude, Self::Wire]
            .into_iter()
            .find(|mode| mode.as_str() == name)
            .ok_or_else(|| UnknownControlChannelMode(name.to_owned()))
    }
}

/// Which way wire traffic went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From this side.
    Send,
    /// From the peer.
    Recv,
}

impl Direction {
    /// `send` or `recv`, the suffix of the event names.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Recv => "recv",
        }
    }
}

/// Configuration of a [`SessionLogger`].
pub struct Options {
    /// Caps the bytes written, those of a continued recording included;
    /// 0 is unlimited.
    pub max_bytes: u64,
    /// Whether wire traffic is recorded.
    pub control_channel_mode: ControlChannelMode,
    /// Rewrites everything logged. Values under credential-like keys are
    /// masked as well when one is set.
    pub redactor: Option<Redactor>,
    /// Cadence of the periodic flush.
    pub flush_interval: Duration,
    /// Number of buffered entries that triggers a flush.
    pub batch_size: usize,
    /// Names the session instance recorded for. The store continues the
    /// recording it holds only when the same instance started it, so a later
    /// session reusing the id never inherits this one's entries.
    pub instance: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_bytes: 0,
            control_channel_mode: ControlChannelMode::default(),
            redactor: None,
            flush_interval: DEFAULT_FLUSH_INTERVAL,
            batch_size: DEFAULT_BATCH_SIZE,
            instance: None,
        }
    }
}

impl fmt::Debug for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("max_bytes", &self.max_bytes)
            .field("control_channel_mode", &self.control_channel_mode)
            .field("redacts", &self.redactor.is_some())
            .field("flush_interval", &self.flush_interval)
            .field("batch_size", &self.batch_size)
            .field("instance", &self.instance)
            .finish()
    }
}

impl Options {
    fn validate(&self) -> Result<()> {
        let invalid = |name, reason| Err(SessionLogError::InvalidOption { name, reason });
        if self.flush_interval.is_zero() || self.flush_interval > MAX_FLUSH_INTERVAL {
            return invalid(
                "flush_interval",
                format!("must be positive and at most {MAX_FLUSH_INTERVAL:?}"),
            );
        }
        if !(1..=MAX_BATCH_SIZE).contains(&self.batch_size) {
            return invalid("batch_size", format!("must be 1 to {MAX_BATCH_SIZE}"));
        }
        Ok(())
    }
}

/// The periodic flush, which ends with its owner.
struct Flusher(JoinHandle<()>);

impl Drop for Flusher {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Records one session at a time into a [`Store`].
///
/// Dropping a logger without [`stop`](Self::stop) loses what is buffered.
pub struct SessionLogger {
    buffer: Arc<Buffer>,
    mode: ControlChannelMode,
    redactor: Option<Redactor>,
    flush_interval: Duration,
    instance: Option<String>,
    flusher: Mutex<Option<Flusher>>,
}

impl fmt::Debug for SessionLogger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionLogger")
            .field("mode", &self.mode)
            .field("instance", &self.instance)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No holder leaves its data half-written, so a poisoned lock is usable.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn warn(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).warn(message);
}

/// Seconds since the epoch, as Python's `time.time()`.
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// Runs a store call, which may wait on a disk, off the async runtime. It
/// runs to its end even if the caller is dropped.
async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|error| SessionLogError::Task(error.to_string()))?
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The snapshot as the reference's dict, whose keys are always all there.
fn snapshot_data(snapshot: &Snapshot) -> Map<String, Value> {
    let mut data = object(json!({
        "screen": snapshot.screen,
        "screen_hash": snapshot.screen_hash,
        "cursor": {"x": snapshot.cursor.x, "y": snapshot.cursor.y},
        "cols": snapshot.cols,
        "rows": snapshot.rows,
        "term": snapshot.term,
        "cursor_at_end": snapshot.cursor_at_end,
        "has_trailing_space": snapshot.has_trailing_space,
        "raw_tail": snapshot.raw_tail,
        "captured_at": snapshot.captured_at,
    }));
    if let Some(prompt) = &snapshot.prompt_detected {
        data.insert(
            "prompt_detected".to_owned(),
            json!({
                "prompt_id": prompt.prompt_id,
                "input_type": prompt.input_type,
                "is_idle": prompt.is_idle,
                "kv_data": prompt.kv_data,
            }),
        );
    }
    data
}

impl SessionLogger {
    /// A logger over `store`. Nothing is written until
    /// [`start`](Self::start).
    ///
    /// # Errors
    ///
    /// [`SessionLogError::InvalidOption`].
    pub fn new(store: Arc<dyn Store>, options: Options) -> Result<Self> {
        options.validate()?;
        Ok(Self {
            buffer: Arc::new(Buffer::new(store, options.max_bytes, options.batch_size)),
            mode: options.control_channel_mode,
            redactor: options.redactor,
            flush_interval: options.flush_interval,
            instance: options.instance,
            flusher: Mutex::new(None),
        })
    }

    /// Begins a recording. A second start moves the logger to the new
    /// session.
    ///
    /// # Errors
    ///
    /// When the store refuses the id or cannot open the recording.
    pub async fn start(&self, session_id: &str) -> Result<()> {
        // Dropped outside the lock, before anything can fail.
        let previous = lock(&self.flusher).take();
        drop(previous);
        let mut metadata = object(json!({"started_at": now()}));
        if let Some(instance) = self.instance.as_deref().filter(|name| !name.is_empty()) {
            metadata.insert(INSTANCE_KEY.to_owned(), instance.into());
        }
        let (buffer, id) = (Arc::clone(&self.buffer), session_id.to_owned());
        blocking(move || buffer.start(&id, &metadata)).await?;
        let flusher = Flusher(tokio::spawn(periodic_flush(
            Arc::clone(&self.buffer),
            self.flush_interval,
        )));
        *lock(&self.flusher) = Some(flusher);
        Ok(())
    }

    /// Flushes what is buffered and ends the recording. Does nothing if none
    /// was started.
    ///
    /// # Errors
    ///
    /// When the store fails. A flush that fails leaves the entries buffered
    /// and the recording open, so `stop` may be called again.
    pub async fn stop(&self) -> Result<()> {
        let flusher = lock(&self.flusher).take();
        drop(flusher);
        let buffer = Arc::clone(&self.buffer);
        blocking(move || buffer.stop()).await
    }

    /// Logs keystrokes sent, redacted, with their CP437 bytes.
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_send(&self, keys: &str) -> Result<()> {
        if self.buffer.quota_spent() {
            return Ok(());
        }
        let keys = self.redact(keys);
        let bytes = STANDARD.encode(encode_cp437(&keys));
        self.write("send", json!({"keys": keys, "bytes_b64": bytes}))
            .await
    }

    /// Logs that a credential of `byte_count` bytes was sent, without it.
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_send_masked(&self, byte_count: usize) -> Result<()> {
        let data = json!({
            "keys": MASK,
            "bytes_b64": STANDARD.encode(MASK),
            "masked": true,
            "byte_count": byte_count,
        });
        self.write("send", data).await
    }

    /// Logs a screen and the bytes that drew it.
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_screen(&self, snapshot: &Snapshot, raw: &[u8]) -> Result<()> {
        if self.buffer.quota_spent() {
            return Ok(());
        }
        self.log_screen_frame(&snapshot_data(snapshot), raw).await
    }

    /// Logs a screen given as the wire frame that was sent, every key of it
    /// kept. The reference's `log_screen`.
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_screen_frame(&self, frame: &Map<String, Value>, raw: &[u8]) -> Result<()> {
        if self.buffer.quota_spent() {
            return Ok(());
        }
        let text = self.redact(&decode_cp437(raw));
        let bytes = STANDARD.encode(encode_cp437(&text));
        let mut data = self.redact_payload(frame);
        data.insert("raw".to_owned(), text.into());
        data.insert("raw_bytes_b64".to_owned(), bytes.into());
        self.write("read", Value::Object(data)).await
    }

    /// Logs a named event. Its data is redacted like a screen: detector
    /// annotations and error texts quote the terminal.
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_event(&self, event: &str, data: &Map<String, Value>) -> Result<()> {
        if self.buffer.quota_spent() {
            return Ok(());
        }
        let data = Value::Object(self.redact_payload(data));
        self.write(event, data).await
    }

    /// Logs a raw wire chunk, in [`ControlChannelMode::Wire`].
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_wire(&self, direction: Direction, text: &str) -> Result<()> {
        if self.mode != ControlChannelMode::Wire || self.buffer.quota_spent() {
            return Ok(());
        }
        let text = self.redact(text);
        let bytes = STANDARD.encode(&text);
        let data = json!({"text": text, "bytes_b64": bytes});
        self.write(&format!("wire_{}", direction.as_str()), data)
            .await
    }

    /// Logs a decoded control frame, in [`ControlChannelMode::Wire`].
    /// Credentials are masked by field name: a `{"token": ...}` frame has no
    /// `token=` for the text rules to find.
    ///
    /// # Errors
    ///
    /// See [`SessionLogError`].
    pub async fn log_control(
        &self,
        direction: Direction,
        control: &Map<String, Value>,
    ) -> Result<()> {
        if self.mode != ControlChannelMode::Wire || self.buffer.quota_spent() {
            return Ok(());
        }
        let data = json!({"control": self.redact_payload(control)});
        self.write(&format!("control_{}", direction.as_str()), data)
            .await
    }

    /// Attaches `context` to every later entry, as `ctx`.
    pub fn set_context<K: Into<String>, V: Into<String>>(
        &self,
        context: impl IntoIterator<Item = (K, V)>,
    ) {
        let context = context
            .into_iter()
            .map(|(key, value)| (key.into(), Value::String(value.into())))
            .collect();
        self.buffer.set_context(context);
    }

    /// Stops attaching a context.
    pub fn clear_context(&self) {
        self.buffer.set_context(Map::new());
    }

    /// Writes out what is buffered.
    ///
    /// # Errors
    ///
    /// When the store fails; the entries then stay buffered.
    pub async fn flush(&self) -> Result<()> {
        let buffer = Arc::clone(&self.buffer);
        blocking(move || buffer.flush()).await
    }

    /// Whether the byte quota is spent, so that nothing more will be written.
    #[must_use]
    pub fn quota_reached(&self) -> bool {
        self.buffer.quota_reached()
    }

    async fn write(&self, event: &str, data: Value) -> Result<()> {
        if self.buffer.push(event, data)? {
            self.flush().await?;
        }
        Ok(())
    }

    fn redact(&self, text: &str) -> String {
        redact_text(text, self.redactor.as_ref())
    }

    /// The recordable copy of a caller's payload: redacted, with credentials
    /// masked by key, if there is a redactor; bounded in depth either way.
    fn redact_payload(&self, data: &Map<String, Value>) -> Map<String, Value> {
        let options = StructureOptions {
            key_aware: self.redactor.is_some(),
            max_depth: None,
        };
        let redact = |text: &str| self.redact(text);
        object(redact_structure(
            &Value::Object(data.clone()),
            &redact,
            options,
        ))
    }
}

/// Flushes on a fixed cadence. A failing store does not end it: the entries
/// stay buffered and the next tick tries again.
async fn periodic_flush(buffer: Arc<Buffer>, every: Duration) {
    let mut ticks = interval_at(Instant::now() + every, every);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let flushing = Arc::clone(&buffer);
        if blocking(move || flushing.flush()).await.is_err() {
            warn("session_logger_periodic_flush_failed");
        }
    }
}
