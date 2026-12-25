// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What stands between a session and the store its recording goes to.
//!
//! A bridge must never wait for a disk, so a session queues what it records
//! and a task of its own writes it, in order. A store that refuses a batch is
//! noted here, for the session to hear of at its next step: the entries stay
//! buffered in the logger, which offers them again with the next flush.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::recording::{Event, Meta, Query, RecordingError, Store};
use crate::sessionlogger::{Direction, SessionLogError, SessionLogger};

/// Most steps waiting to be written.
const MAX_QUEUED_STEPS: usize = 20_000;
/// Most bytes of them.
const MAX_QUEUED_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No holder leaves its data half-written, so a poisoned lock is usable.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn warn(message: &str) {
    provide_telemetry::get_logger(Some("uterm.cli.recording")).warn(message);
}

/// A batch the store would not take.
#[derive(Debug, Clone)]
struct Refusal {
    error: String,
    entries: usize,
}

/// The store as one recording sees it.
pub(super) struct RecordingWriter {
    store: Arc<dyn Store>,
    /// The session's id was given away: what is still on its way to the old
    /// recording is dropped, not written into the next holder's.
    retired: Arc<AtomicBool>,
    refused: Mutex<Option<Refusal>>,
}

impl RecordingWriter {
    pub(super) fn new(store: Arc<dyn Store>, retired: Arc<AtomicBool>) -> Self {
        Self {
            store,
            retired,
            refused: Mutex::new(None),
        }
    }

    /// Why the last batch was refused, until the store takes one again.
    pub(super) fn failure(&self) -> Option<String> {
        lock(&self.refused).as_ref().map(|r| r.error.clone())
    }

    /// The entries of the batch last refused.
    pub(super) fn unwritten(&self) -> usize {
        lock(&self.refused).as_ref().map_or(0, |r| r.entries)
    }

    fn retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }
}

impl Store for RecordingWriter {
    fn start_session(
        &self,
        session_id: &str,
        metadata: &Map<String, Value>,
    ) -> Result<(), RecordingError> {
        if self.retired() {
            return Ok(());
        }
        self.store.start_session(session_id, metadata)
    }

    fn append_events(&self, session_id: &str, events: &[Event]) -> Result<(), RecordingError> {
        let written = if self.retired() {
            Ok(())
        } else {
            self.store.append_events(session_id, events)
        };
        *lock(&self.refused) = written.as_ref().err().map(|error| Refusal {
            error: error.to_string(),
            entries: events.len(),
        });
        written
    }

    fn end_session(&self, session_id: &str) -> Result<(), RecordingError> {
        if self.retired() {
            return Ok(());
        }
        self.store.end_session(session_id)
    }

    fn recording_meta(&self, session_id: &str) -> Result<Meta, RecordingError> {
        self.store.recording_meta(session_id)
    }

    fn get_entries(&self, session_id: &str, query: &Query) -> Result<Vec<Event>, RecordingError> {
        self.store.get_entries(session_id, query)
    }

    fn get_path(&self, session_id: &str) -> Result<Option<PathBuf>, RecordingError> {
        self.store.get_path(session_id)
    }
}

/// One thing to record.
pub(super) enum Entry {
    Wire(Direction, String),
    Control(Direction, Map<String, Value>),
    Event(&'static str, Map<String, Value>),
    Screen(Map<String, Value>, Vec<u8>),
    Input(String),
    /// Input typed at a password prompt: its length only.
    Masked(usize),
}

/// A recording: what one connection attempt logs.
pub(super) struct Recording {
    pub(super) log: SessionLogger,
    pub(super) writer: Arc<RecordingWriter>,
    /// The store would not open it, so there is nothing to write to.
    abandoned: AtomicBool,
}

impl Recording {
    pub(super) fn new(log: SessionLogger, writer: Arc<RecordingWriter>) -> Self {
        Self {
            log,
            writer,
            abandoned: AtomicBool::new(false),
        }
    }

    pub(super) fn abandoned(&self) -> bool {
        self.abandoned.load(Ordering::Acquire)
    }

    async fn write(&self, entry: Entry) -> Result<(), SessionLogError> {
        match entry {
            Entry::Wire(direction, text) => self.log.log_wire(direction, &text).await,
            Entry::Control(direction, frame) => self.log.log_control(direction, &frame).await,
            Entry::Event(event, data) => self.log.log_event(event, &data).await,
            Entry::Screen(frame, raw) => self.log.log_screen_frame(&frame, &raw).await,
            Entry::Input(keys) => self.log.log_send(&keys).await,
            Entry::Masked(count) => self.log.log_send_masked(count).await,
        }
    }
}

/// What the writing task is asked for.
enum Job {
    Start(Arc<Recording>),
    Write(Arc<Recording>, Vec<Entry>, usize),
    Flush(Arc<Recording>, oneshot::Sender<Result<(), String>>),
    Stop(Arc<Recording>),
    Settle(oneshot::Sender<()>),
}

/// How much is waiting to be written.
#[derive(Default)]
struct Backlog {
    steps: AtomicUsize,
    bytes: AtomicUsize,
}

/// The queue in front of a session's writing task. The task ends, closing
/// what is open, when the queue is dropped and written out.
pub(super) struct Queue {
    jobs: mpsc::UnboundedSender<Job>,
    backlog: Arc<Backlog>,
}

impl Queue {
    pub(super) fn new(session_id: String, runtime: &tokio::runtime::Handle) -> Self {
        let (jobs, received) = mpsc::unbounded_channel();
        let backlog = Arc::new(Backlog::default());
        let task = WritingTask {
            session_id,
            backlog: Arc::clone(&backlog),
            open: None,
            unclosed: None,
        };
        runtime.spawn(task.run(received));
        Self { jobs, backlog }
    }

    /// Whether another step of `bytes` may be queued.
    pub(super) fn has_room(&self, bytes: usize) -> bool {
        let queued = self.backlog.bytes.load(Ordering::Acquire);
        self.backlog.steps.load(Ordering::Acquire) < MAX_QUEUED_STEPS
            && (queued == 0 || queued.saturating_add(bytes) <= MAX_QUEUED_BYTES)
    }

    // The task outlives every sender, unless the runtime is shutting down, and
    // then there is nobody left to write anything.
    fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    pub(super) fn start(&self, recording: Arc<Recording>) {
        self.send(Job::Start(recording));
    }

    pub(super) fn write(&self, recording: Arc<Recording>, entries: Vec<Entry>, bytes: usize) {
        self.backlog.steps.fetch_add(1, Ordering::AcqRel);
        self.backlog.bytes.fetch_add(bytes, Ordering::AcqRel);
        self.send(Job::Write(recording, entries, bytes));
    }

    pub(super) fn stop(&self, recording: Arc<Recording>) {
        self.send(Job::Stop(recording));
    }

    /// Asks for `recording` to be flushed once what is queued is written.
    pub(super) fn flush(&self, recording: Arc<Recording>) -> oneshot::Receiver<Result<(), String>> {
        let (done, flushed) = oneshot::channel();
        self.send(Job::Flush(recording, done));
        flushed
    }

    /// Asks for the recording that could not be closed to be closed again.
    pub(super) fn settle(&self) -> oneshot::Receiver<()> {
        let (done, settled) = oneshot::channel();
        self.send(Job::Settle(done));
        settled
    }
}

struct WritingTask {
    session_id: String,
    backlog: Arc<Backlog>,
    open: Option<Arc<Recording>>,
    /// The last recording, when closing it failed. Its entries are its own:
    /// they are never written into the next.
    unclosed: Option<Arc<Recording>>,
}

impl WritingTask {
    async fn run(mut self, mut jobs: mpsc::UnboundedReceiver<Job>) {
        while let Some(job) = jobs.recv().await {
            match job {
                Job::Start(recording) => self.start(recording).await,
                Job::Write(recording, entries, bytes) => {
                    if !recording.abandoned() {
                        self.write(&recording, entries).await;
                    }
                    self.backlog.steps.fetch_sub(1, Ordering::AcqRel);
                    self.backlog.bytes.fetch_sub(bytes, Ordering::AcqRel);
                }
                Job::Flush(recording, done) => {
                    let flushed = recording.log.flush().await;
                    // The caller may have stopped waiting.
                    let _ = done.send(flushed.map_err(|error| error.to_string()));
                }
                Job::Stop(recording) => self.stop(recording).await,
                Job::Settle(done) => {
                    self.settle().await;
                    let _ = done.send(());
                }
            }
        }
        if let Some(recording) = self.open.take() {
            self.stop(recording).await;
        }
        self.settle().await;
    }

    async fn start(&mut self, recording: Arc<Recording>) {
        if let Err(error) = recording.log.start(&self.session_id).await {
            // The session runs either way; it just goes unrecorded.
            recording.abandoned.store(true, Ordering::Release);
            self.warn("start_failed", &error);
            return;
        }
        self.open = Some(recording);
    }

    async fn write(&self, recording: &Recording, entries: Vec<Entry>) {
        for entry in entries {
            if let Err(error) = recording.write(entry).await {
                // A refused batch is told of at the session's next step; an
                // entry no store could hold is only missing.
                self.warn("write_failed", &error);
            }
        }
    }

    async fn stop(&mut self, recording: Arc<Recording>) {
        self.open = None;
        if recording.abandoned() {
            return;
        }
        if let Err(error) = recording.log.stop().await {
            self.warn("write_failed", &error);
            self.unclosed = Some(recording);
        }
    }

    async fn settle(&mut self) {
        let Some(recording) = self.unclosed.take() else {
            return;
        };
        if let Err(error) = recording.log.stop().await {
            let unwritten = recording.writer.unwritten();
            self.warn(&format!("dropped unwritten_entries={unwritten}"), &error);
        }
    }

    fn warn(&self, what: &str, error: &SessionLogError) {
        let session_id = &self.session_id;
        warn(&format!(
            "hosted_session_recording_{what} session_id={session_id:?} error={error}"
        ));
    }
}
