// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recording of a hosted session.
//!
//! The session's bridge tells a [`SessionRecorder`] what it does. A recording
//! belongs to a connection: one is opened before each attempt to connect and
//! closed when the attempt, or the connection, ends; the store continues it
//! under the same instance. Nothing here waits for the store. A store that
//! refuses entries ends the connection at the next step, which reconnects,
//! and the entries are offered again.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Map, Value};
use tokio::runtime::Handle;

use super::recording_writer::{lock, warn, Entry, Queue, Recording, RecordingWriter};
use super::session_recording_settle::ScreenTiming;
use crate::annotation::{Annotation, AnnotationError, PatternDetector, StreamingDetector};
use crate::bridge::{BoxError, LinkError, Observer};
use crate::hub::SharedClock;
use crate::recording::Store;
use crate::redaction::{default_rules, RedactionError, Redactor, StreamRedactor};
use crate::screen::{encode_cp437, split_incomplete_escape, strip_ansi, MAX_ESCAPE_CARRY};
use crate::serverconfig::{ControlChannelMode as ConfiguredMode, RecordingConfig};
use crate::sessionlogger::{
    ControlChannelMode, Direction, Options, SessionLogError, SessionLogger, MAX_BATCH_SIZE,
    MAX_FLUSH_INTERVAL,
};

/// Most match keys remembered; at that many a set starts over.
const MAX_MATCH_KEYS: usize = 1024;
/// The fastest flush a configured interval can ask for.
const MIN_FLUSH_INTERVAL: Duration = Duration::from_millis(1);
/// What an entry costs in the queue besides its text.
const ENTRY_OVERHEAD: usize = 256;

/// `None` only if the pattern were wrong.
static PASSWORD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)password|passphrase").ok());

/// Whether a screen asks for a secret: its last line names one and ends in a
/// colon.
fn at_password_prompt(text: &str) -> bool {
    let last_line = text.trim_end().rsplit('\n').next().unwrap_or_default();
    // Without the pattern everything typed counts as a secret.
    let names_one = || {
        let pattern = PASSWORD.as_ref();
        pattern.is_none_or(|pattern| pattern.is_match(last_line))
    };
    last_line.ends_with(':') && names_one()
}

/// Why a session is not recorded, or not completely.
#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    /// There is no Tokio runtime to write from.
    #[error("a session recorder needs a Tokio runtime")]
    NoRuntime,
    /// There is no randomness to name the recording by.
    #[error("no randomness: {0}")]
    Random(#[from] getrandom::Error),
    /// The rules that mask secrets could not be built.
    #[error(transparent)]
    Redaction(#[from] RedactionError),
    /// The rules that annotate could not be built.
    #[error(transparent)]
    Annotation(#[from] AnnotationError),
    /// The store refused a batch, and has taken none since.
    #[error("{0}")]
    Store(String),
    /// Too much waits for a slow store.
    #[error("the recording store does not keep up with the session")]
    Behind,
}

fn insert_bounded(keys: &mut HashSet<String>, key: &str) {
    if keys.len() >= MAX_MATCH_KEYS {
        keys.clear();
    }
    keys.insert(key.to_owned());
}

/// Keeps a match from being annotated twice, once as streamed output and once
/// on the screen it ends up on. A command typed twice is still two: a match
/// first seen on a screen excuses only the next chunk of output.
#[derive(Default)]
struct Matches {
    /// Every match annotated in this recording.
    recorded: HashSet<String>,
    /// Those a screen annotated since the last chunk of output.
    screen_only: HashSet<String>,
}

impl Matches {
    /// Whether to annotate a match found on a screen. One without a key
    /// always is.
    fn on_screen(&mut self, key: &str) -> bool {
        if key.is_empty() {
            return true;
        }
        if self.recorded.contains(key) {
            return false;
        }
        insert_bounded(&mut self.recorded, key);
        insert_bounded(&mut self.screen_only, key);
        true
    }

    /// Whether to annotate a match found in output.
    fn in_output(&mut self, key: &str) -> bool {
        if key.is_empty() {
            return true;
        }
        if self.screen_only.remove(key) {
            return false;
        }
        insert_bounded(&mut self.recorded, key);
        true
    }
}

struct Detectors {
    screen: PatternDetector,
    input: StreamingDetector,
    output: StreamingDetector,
}

struct State {
    enabled: bool,
    open: Option<Arc<Recording>>,
    detectors: Option<Detectors>,
    matches: Matches,
    /// An escape sequence the last chunk of output ended inside of.
    escape_carry: String,
    /// Numbers screens and input, for annotations to refer to.
    event_seq: i64,
    at_password_prompt: bool,
    timing: ScreenTiming,
}

impl State {
    /// The open recording, or why it takes nothing.
    fn recording(&mut self) -> Result<Option<Arc<Recording>>, RecorderError> {
        self.open.take_if(|recording| recording.abandoned());
        match &self.open {
            None => Ok(None),
            Some(recording) => match recording.writer.failure() {
                Some(error) => Err(RecorderError::Store(error)),
                None => Ok(Some(Arc::clone(recording))),
            },
        }
    }

    /// Takes in a screen and returns what of it is recorded.
    fn screen(
        &mut self,
        frame: &Map<String, Value>,
        now: f64,
        recording: bool,
        annotate: bool,
    ) -> Vec<Entry> {
        let raw = frame_text(frame, "screen");
        self.timing.recorded(now, raw);
        let text = strip_ansi(raw);
        self.at_password_prompt = at_password_prompt(&text);
        if !recording {
            return Vec::new();
        }
        let mut entries = vec![Entry::Screen(frame.clone(), encode_cp437(raw))];
        self.event_seq = self.event_seq.saturating_add(1);
        if let Some(detectors) = self.detectors.as_ref().filter(|_| annotate) {
            let found = found(detectors.screen.detect("read", &text, self.event_seq));
            let new = found
                .iter()
                .filter(|match_| self.matches.on_screen(&match_.match_key));
            entries.extend(new.map(annotation));
        }
        entries
    }

    /// Looks through output, without the escape sequences in it: one split
    /// between two chunks would leave its tail behind as text.
    fn output(&mut self, data: &str) -> Vec<Entry> {
        let Some(detectors) = self.detectors.as_mut().filter(|_| !data.is_empty()) else {
            return Vec::new();
        };
        let joined = format!("{}{data}", self.escape_carry);
        let (text, carry) = split_incomplete_escape(&joined, MAX_ESCAPE_CARRY);
        let text = strip_ansi(text);
        carry.clone_into(&mut self.escape_carry);
        let found = found(detectors.output.detect("read", &text, self.event_seq));
        let new = found
            .iter()
            .filter(|match_| self.matches.in_output(&match_.match_key));
        let entries = new.map(annotation).collect();
        self.matches.screen_only.clear();
        entries
    }

    fn input(&mut self, data: &str) -> Vec<Entry> {
        let entry = if self.at_password_prompt {
            Entry::Masked(encode_cp437(data).len())
        } else {
            Entry::Input(data.to_owned())
        };
        self.event_seq = self.event_seq.saturating_add(1);
        let detectors = self.detectors.as_mut();
        let found = detectors.map_or_else(Vec::new, |detectors| {
            found(detectors.input.detect("send", data, self.event_seq))
        });
        std::iter::once(entry)
            .chain(found.iter().map(annotation))
            .collect()
    }
}

fn frame_text<'a>(frame: &'a Map<String, Value>, key: &str) -> &'a str {
    frame.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What a detector found. Text it refuses is recorded without annotations.
fn found(annotations: Result<Vec<Annotation>, AnnotationError>) -> Vec<Annotation> {
    annotations.unwrap_or_else(|_| {
        warn("hosted_session_annotation_failed");
        Vec::new()
    })
}

fn annotation(found: &Annotation) -> Entry {
    Entry::Event("annotation", found.to_dict())
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Records a session into a [`Store`], as its bridge's [`Observer`].
pub struct SessionRecorder {
    session_id: String,
    instance: String,
    store: Arc<dyn Store>,
    config: RecordingConfig,
    redactor: Option<Arc<StreamRedactor>>,
    clock: SharedClock,
    retired: Arc<AtomicBool>,
    queue: Queue,
    state: Mutex<State>,
}

impl SessionRecorder {
    /// A recorder, not yet [enabled](Self::set_enabled), that annotates with
    /// `detector` if there is one. Dropping it closes an open recording.
    ///
    /// # Errors
    ///
    /// [`RecorderError::NoRuntime`] outside of a Tokio runtime, and a rule set
    /// that cannot be built.
    pub fn new(
        session_id: impl Into<String>,
        store: Arc<dyn Store>,
        config: RecordingConfig,
        detector: Option<&PatternDetector>,
        clock: SharedClock,
    ) -> Result<Self, RecorderError> {
        let runtime = Handle::try_current().map_err(|_| RecorderError::NoRuntime)?;
        let session_id = session_id.into();
        let mut instance = [0u8; 16];
        getrandom::getrandom(&mut instance)?;
        let redactor = config
            .redact_sensitive
            .then(|| StreamRedactor::new(&default_rules()).map(Arc::new));
        let detectors = detector.map(|detector| {
            Ok::<_, AnnotationError>(Detectors {
                screen: detector.clone(),
                input: StreamingDetector::new(detector.clone(), 0)?,
                output: StreamingDetector::new(detector.clone(), 0)?,
            })
        });
        let state = State {
            enabled: false,
            open: None,
            detectors: detectors.transpose()?,
            matches: Matches::default(),
            escape_carry: String::new(),
            event_seq: 0,
            at_password_prompt: false,
            timing: ScreenTiming::new(config.screen_interval_s),
        };
        Ok(Self {
            instance: hex::encode(instance),
            store,
            redactor: redactor.transpose()?,
            config,
            clock,
            retired: Arc::new(AtomicBool::new(false)),
            queue: Queue::new(session_id.clone(), &runtime),
            session_id,
            state: Mutex::new(state),
        })
    }

    /// Goes on recording as `instance`: the store continues a recording for
    /// the instance that started it only, so that a session reusing an id
    /// never adds to another's.
    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = instance.into();
        self
    }

    /// The name this recorder's recordings are known to the store by.
    #[must_use]
    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// Whether the next attempt to connect is recorded. An open recording is
    /// not affected.
    pub fn set_enabled(&self, enabled: bool) {
        lock(&self.state).enabled = enabled;
    }

    /// Whether [`Observer::record_settled_screen`] should be offered screens.
    #[must_use]
    pub fn records_screens(&self) -> bool {
        let state = lock(&self.state);
        state.enabled && state.timing.records_screens()
    }

    /// Drops everything not yet written, now and later: the session was
    /// deleted, and its id may soon be another's.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    /// Waits until everything so far is written, or lost: a recording that
    /// could not be closed is tried once more.
    pub async fn settle(&self) {
        // An error is a runtime that is shutting down.
        let _ = self.queue.settle().await;
    }

    /// Writes out what the open recording has buffered.
    ///
    /// # Errors
    ///
    /// [`RecorderError::Store`]. The entries stay buffered.
    pub async fn flush(&self) -> Result<(), RecorderError> {
        let recording = {
            let mut state = lock(&self.state);
            state.open.take_if(|recording| recording.abandoned());
            state.open.clone()
        };
        let Some(recording) = recording else {
            return Ok(());
        };
        match self.queue.flush(recording).await {
            Ok(flushed) => flushed.map_err(RecorderError::Store),
            Err(_) => Err(RecorderError::NoRuntime),
        }
    }

    /// Records an operator's annotation, if a recording is open.
    ///
    /// # Errors
    ///
    /// [`RecorderError::Store`] or [`RecorderError::Behind`].
    pub fn record_annotation(&self, data: Map<String, Value>) -> Result<(), RecorderError> {
        let bytes = data.values().map(|value| value.to_string().len()).sum();
        self.step(bytes, |_, _| vec![Entry::Event("annotation", data)])
    }

    /// Runs one step: `record` sees whether a recording is open and returns
    /// what goes into it. Refused, it changes nothing.
    pub(super) fn external(&self, frame: Option<&Map<String, Value>>) {
        let Some(frame) = frame.filter(|_| lock(&self.state).enabled) else {
            self.attempt_ended(None);
            return;
        };
        if lock(&self.state).open.is_none() {
            self.attempt_started();
        }
        let mut clean = frame.clone();
        clean.remove("ansi_repaint");
        let Ok(payload) = serde_json::to_string(&clean) else {
            return;
        };
        if self.frame_sent(&payload, &clean).is_err() {
            warn("external_recording_write_failed");
            return;
        }
        if frame_text(frame, "type") == "term" {
            let data = frame_text(frame, "data");
            if self
                .step(data.len(), |_, _| {
                    vec![Entry::Event("term", object(json!({"data":data})))]
                })
                .is_err()
            {
                warn("external_recording_write_failed");
            }
        }
    }
    fn step(
        &self,
        bytes: usize,
        record: impl FnOnce(&mut State, bool) -> Vec<Entry>,
    ) -> Result<(), RecorderError> {
        let mut state = lock(&self.state);
        self.step_locked(&mut state, bytes, record)
    }

    fn step_locked(
        &self,
        state: &mut State,
        bytes: usize,
        record: impl FnOnce(&mut State, bool) -> Vec<Entry>,
    ) -> Result<(), RecorderError> {
        let recording = state.recording()?;
        let bytes = bytes.saturating_add(ENTRY_OVERHEAD);
        if recording.is_some() && !self.queue.has_room(bytes) {
            return Err(RecorderError::Behind);
        }
        let entries = record(state, recording.is_some());
        // Queued under the lock, so in the order of the steps.
        if let Some(recording) = recording.filter(|_| !entries.is_empty()) {
            self.queue.write(recording, entries, bytes);
        }
        Ok(())
    }

    fn wire(&self) -> bool {
        self.config.control_channel_mode == ConfiguredMode::Wire
    }

    fn logger(&self) -> Result<Recording, SessionLogError> {
        let store = Arc::clone(&self.store);
        let writer = Arc::new(RecordingWriter::new(store, Arc::clone(&self.retired)));
        // Settings a logger would refuse are brought into its range.
        let interval = Duration::try_from_secs_f64(self.config.flush_interval_s);
        let batch_size = usize::try_from(self.config.flush_batch_size);
        let options = Options {
            max_bytes: u64::try_from(self.config.max_bytes).unwrap_or(0),
            control_channel_mode: if self.wire() {
                ControlChannelMode::Wire
            } else {
                ControlChannelMode::Exclude
            },
            redactor: self
                .redactor
                .clone()
                .map(|redactor| -> Redactor { Box::new(move |text| redactor.redact(text)) }),
            flush_interval: interval
                .unwrap_or(MAX_FLUSH_INTERVAL)
                .clamp(MIN_FLUSH_INTERVAL, MAX_FLUSH_INTERVAL),
            batch_size: batch_size.unwrap_or(1).clamp(1, MAX_BATCH_SIZE),
            instance: Some(self.instance.clone()),
        };
        let log = SessionLogger::new(Arc::clone(&writer) as Arc<dyn Store>, options)?;
        Ok(Recording::new(log, writer))
    }
}

impl Observer for SessionRecorder {
    fn attempt_started(&self) {
        let mut state = lock(&self.state);
        // Nobody waits: whatever comes next is queued behind it.
        drop(self.queue.settle());
        if state.open.is_some() || !state.enabled || self.retired.load(Ordering::Acquire) {
            return;
        }
        match self.logger() {
            Ok(recording) => {
                let recording = Arc::new(recording);
                self.queue.start(Arc::clone(&recording));
                state.open = Some(recording);
            }
            Err(_) => warn("hosted_session_recording_start_failed"),
        }
    }

    fn connected(&self) -> Result<(), BoxError> {
        let data = object(json!({"session_id": self.session_id}));
        Ok(self.step(0, |_, _| vec![Entry::Event("runtime_started", data)])?)
    }

    fn frame_sent(&self, payload: &str, frame: &Map<String, Value>) -> Result<(), BoxError> {
        let now = self.clock.monotonic();
        let kind = frame_text(frame, "type");
        let step = self.step(payload.len(), |state, recording| {
            let mut entries = Vec::new();
            if recording && self.wire() {
                entries.push(Entry::Wire(Direction::Send, payload.to_owned()));
                // Output is the wire text itself, and a screen is an entry of
                // its own.
                if !matches!(kind, "term" | "snapshot") {
                    entries.push(Entry::Control(Direction::Send, frame.clone()));
                }
            }
            match kind {
                "snapshot" => entries.extend(state.screen(frame, now, recording, true)),
                "term" => {
                    state.timing.output(now);
                    if recording {
                        entries.extend(state.output(frame_text(frame, "data")));
                    }
                }
                _ => {}
            }
            entries
        });
        Ok(step?)
    }

    fn wire_received(&self, text: &str) -> Result<(), BoxError> {
        let wire = self.wire();
        let entry = || Entry::Wire(Direction::Recv, text.to_owned());
        Ok(self.step(text.len(), |_, _| wire.then(entry).into_iter().collect())?)
    }

    fn control_received(&self, message: &Map<String, Value>) -> Result<(), BoxError> {
        let wire = self.wire();
        let entry = || Entry::Control(Direction::Recv, message.clone());
        // Its text was counted when it came off the wire.
        Ok(self.step(0, |_, _| wire.then(entry).into_iter().collect())?)
    }

    fn input_received(&self, data: &str) -> Result<(), BoxError> {
        Ok(self.step(data.len(), |state, recording| {
            if recording {
                state.input(data)
            } else {
                Vec::new()
            }
        })?)
    }

    fn record_settled_screen(
        &self,
        screen: &dyn Fn() -> Option<Map<String, Value>>,
    ) -> Result<(), BoxError> {
        let outputs = {
            let mut state = lock(&self.state);
            let Some(recording) = state.recording()? else {
                return Ok(());
            };
            // Past its quota nothing is recorded, so nothing is drawn.
            if !state.timing.due(self.clock.monotonic()) || recording.log.quota_reached() {
                return Ok(());
            }
            state.timing.outputs()
        };
        // Drawn without the lock: the session goes on meanwhile.
        let Some(frame) = screen() else {
            return Ok(());
        };
        let raw = frame_text(&frame, "screen");
        let mut state = lock(&self.state);
        // A viewer's screen may have come in between.
        if state.recording()?.is_none() || !state.timing.owed() {
            return Ok(());
        }
        let now = self.clock.monotonic();
        let step = self.step_locked(&mut state, raw.len(), |state, recording| {
            if state.timing.unchanged(raw) {
                return Vec::new();
            }
            state.screen(&frame, now, recording, false)
        });
        state.timing.keep_since(outputs);
        Ok(step?)
    }

    fn attempt_ended(&self, error: Option<&LinkError>) {
        if let Some(error) = error {
            let data = object(json!({"error": error.to_string()}));
            let logged = self.step(0, |_, _| vec![Entry::Event("runtime_error", data)]);
            if logged.is_err() {
                warn("hosted_session_recording_write_failed");
            }
        }
        let mut state = lock(&self.state);
        // The next recording annotates what it sees afresh.
        state.escape_carry.clear();
        state.matches = Matches::default();
        if let Some(recording) = state.open.take() {
            self.queue.stop(recording);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::at_password_prompt;

    #[test]
    fn a_prompt_is_the_last_line_of_the_screen() {
        for (screen, asks) in [
            ("login as: tim\nPassword:", true),
            ("[sudo] password for tim: \n\n", true),
            ("Enter passphrase for key 'k':", true),
            ("password: ok:", true),
            ("Password:\n$", false),
            ("password\nlogin:", false),
            ("password", false),
            ("login:", false),
            ("", false),
        ] {
            assert_eq!(at_password_prompt(screen), asks, "{screen:?}");
        }
    }
}
