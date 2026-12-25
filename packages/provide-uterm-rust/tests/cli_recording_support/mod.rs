// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session recorder over a store that can be told to fail.

// Reason: each test binary uses its own part of this module, and a test
// asserts by panicking.
#![allow(dead_code, unreachable_pub, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use provide_uterm::annotation::PatternDetector;
use provide_uterm::bridge::Observer;
use provide_uterm::cli::SessionRecorder;
use provide_uterm::controlchannel::{encode_control_frame, encode_terminal_data};
use provide_uterm::hub::{ManualClock, SharedClock};
use provide_uterm::recording::{Event, InMemoryStore, Meta, Query, RecordingError, Store};
use provide_uterm::serverconfig::RecordingConfig;
use serde_json::{json, Map, Value};

pub type Object = Map<String, Value>;

pub const ID: &str = "rec";
pub const WAIT: Duration = Duration::from_secs(10);

pub fn object(value: &Value) -> Object {
    value.as_object().expect("object").clone()
}

/// A store that can be told to refuse or to wait.
#[derive(Default)]
pub struct TestStore {
    pub inner: InMemoryStore,
    pub refuses_start: AtomicBool,
    pub refuses: AtomicBool,
    pub refused: AtomicUsize,
    pub ended: AtomicUsize,
    pub blocked: Mutex<bool>,
    pub released: Condvar,
}

pub fn full() -> RecordingError {
    std::io::Error::other("disk full").into()
}

impl TestStore {
    pub fn refuse(&self, refuses: bool) {
        self.refuses.store(refuses, Ordering::SeqCst);
    }

    pub fn block(&self, blocked: bool) {
        *self.blocked.lock().expect("lock") = blocked;
        self.released.notify_all();
    }
}

impl Store for TestStore {
    fn start_session(&self, id: &str, metadata: &Object) -> Result<(), RecordingError> {
        if self.refuses_start.load(Ordering::SeqCst) {
            return Err(full());
        }
        self.inner.start_session(id, metadata)
    }

    fn append_events(&self, id: &str, events: &[Event]) -> Result<(), RecordingError> {
        let blocked = self.blocked.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            self.released
                .wait_timeout_while(blocked, WAIT, |blocked| *blocked),
        );
        if self.refuses.load(Ordering::SeqCst) {
            self.refused.fetch_add(1, Ordering::SeqCst);
            return Err(full());
        }
        self.inner.append_events(id, events)
    }

    fn end_session(&self, id: &str) -> Result<(), RecordingError> {
        self.ended.fetch_add(1, Ordering::SeqCst);
        self.inner.end_session(id)
    }

    fn recording_meta(&self, id: &str) -> Result<Meta, RecordingError> {
        self.inner.recording_meta(id)
    }

    fn get_entries(&self, id: &str, query: &Query) -> Result<Vec<Event>, RecordingError> {
        self.inner.get_entries(id, query)
    }
}

/// Nothing is flushed unless a batch is full or the recording ends.
pub fn config() -> RecordingConfig {
    RecordingConfig {
        flush_interval_s: 3600.0,
        ..RecordingConfig::default()
    }
}

pub struct Rig {
    pub recorder: SessionRecorder,
    pub store: Arc<TestStore>,
    pub clock: Arc<ManualClock>,
}

impl Rig {
    pub fn new(config: RecordingConfig, detector: bool) -> Self {
        let store = Arc::new(TestStore::default());
        let clock = Arc::new(ManualClock::new(0.0));
        let detector = detector.then(PatternDetector::default);
        let recorder = SessionRecorder::new(
            ID,
            Arc::clone(&store) as Arc<dyn Store>,
            config,
            detector.as_ref(),
            Arc::clone(&clock) as SharedClock,
        )
        .expect("recorder");
        recorder.set_enabled(true);
        Self {
            recorder,
            store,
            clock,
        }
    }

    pub fn started(config: RecordingConfig, detector: bool) -> Self {
        let rig = Self::new(config, detector);
        rig.recorder.attempt_started();
        rig
    }

    pub fn outbound(&self, frame: &Value) {
        let frame = object(frame);
        let payload = match frame["type"].as_str() {
            Some("term") => encode_terminal_data(frame["data"].as_str().expect("data")),
            _ => encode_control_frame(&frame),
        };
        self.recorder.frame_sent(&payload, &frame).expect("sent");
    }

    pub fn screen(&self, screen: &str) {
        self.outbound(&json!({"type": "snapshot", "screen": screen}));
    }

    pub fn term(&self, data: &str) {
        self.outbound(&json!({"type": "term", "data": data}));
    }

    pub fn input(&self, data: &str) {
        self.recorder.input_received(data).expect("input");
    }

    pub fn step(&self, step: &Value) {
        let argument = &step[1];
        let text = || argument.as_str().expect("text");
        match step[0].as_str() {
            Some("event") => {
                assert_eq!(argument, "runtime_started");
                self.recorder.connected().expect("connected");
            }
            Some("outbound") => self.outbound(argument),
            Some("send") => self.input(text()),
            Some("wire_recv") => self.recorder.wire_received(text()).expect("wire"),
            Some("control_recv") => {
                let message = object(argument);
                self.recorder.control_received(&message).expect("control");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Ends the attempt while the store refuses what it has recorded.
    pub async fn end_refused(&self) {
        self.store.refuse(true);
        self.recorder.attempt_ended(None);
        let refused = async {
            while self.store.refused.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(WAIT, refused).await.expect("in time");
        assert_eq!(self.names(), ["log_start"]);
    }

    pub async fn end(&self) -> Vec<Value> {
        self.recorder.attempt_ended(None);
        self.recorder.settle().await;
        self.entries()
    }

    /// The entries as the corpora have them: without when.
    pub fn entries(&self) -> Vec<Value> {
        let page = |offset: usize| {
            let query = Query {
                limit: 500,
                offset: i64::try_from(offset).ok(),
                event: None,
            };
            self.store.get_entries(ID, &query).expect("entries")
        };
        let mut entries = page(0);
        while !entries.is_empty() && entries.len() % 500 == 0 {
            entries.extend(page(entries.len()));
        }
        entries
            .into_iter()
            .map(|mut entry| {
                entry.remove("ts").expect("ts");
                if entry["event"] == "log_start" {
                    entry["data"] = json!({"stripped": true});
                }
                Value::Object(entry)
            })
            .collect()
    }

    pub fn names(&self) -> Vec<String> {
        names(&self.entries())
    }
}

pub fn names(entries: &[Value]) -> Vec<String> {
    let name = |entry: &Value| entry["event"].as_str().expect("event").to_owned();
    entries.iter().map(name).collect()
}

/// `key` of the data of every `event`.
pub fn data_of(entries: &[Value], event: &str, key: &str) -> Vec<String> {
    let of_event = entries.iter().filter(|entry| entry["event"] == event);
    of_event
        .map(|entry| entry["data"][key].as_str().unwrap_or("?").to_owned())
        .collect()
}

pub fn found(entries: &[Value]) -> Vec<String> {
    data_of(entries, "annotation", "description")
}

impl Rig {
    pub fn tick(&self, at: f64, screen: &str) {
        self.clock.set_monotonic(at);
        let frame = || Some(object(&json!({"type": "snapshot", "screen": screen})));
        self.recorder
            .record_settled_screen(&frame)
            .expect("settled");
    }
}
