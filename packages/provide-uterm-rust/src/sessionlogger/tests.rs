// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Go port's unit tests (`sessionlogger_test.go` and the white-box half
//! of `golden_test.go`), plus the limits this port adds.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tokio::sync::Notify;

use super::*;
use crate::recording::{
    instance, Event, InMemoryStore, LocalFileStore, Meta, Query, Result as StoreResult,
};
use crate::redaction::{make_redactor, DEPTH_LIMIT_MARKER, SENSITIVE_KEY_MARKER};
use crate::session::PromptDetection;

const ID: &str = "sess-1";
/// Keeps the periodic flush out of a test.
const QUIET: Duration = Duration::from_secs(60 * 60);

/// An in-memory store that can be made to fail.
#[derive(Default)]
struct Flaky {
    inner: InMemoryStore,
    appends_fail: AtomicBool,
    meta_fails: bool,
    failures: AtomicUsize,
    failed: Notify,
}

impl Flaky {
    fn set_failing(&self, failing: bool) {
        self.appends_fail.store(failing, Ordering::SeqCst);
    }
}

fn down() -> RecordingError {
    RecordingError::Full("store down")
}

impl Store for Flaky {
    fn start_session(&self, id: &str, metadata: &Map<String, Value>) -> StoreResult<()> {
        self.inner.start_session(id, metadata)
    }

    fn append_events(&self, id: &str, events: &[Event]) -> StoreResult<()> {
        if self.appends_fail.load(Ordering::SeqCst) {
            self.failures.fetch_add(1, Ordering::SeqCst);
            self.failed.notify_one();
            return Err(down());
        }
        self.inner.append_events(id, events)
    }

    fn end_session(&self, id: &str) -> StoreResult<()> {
        self.inner.end_session(id)
    }

    fn recording_meta(&self, id: &str) -> StoreResult<Meta> {
        if self.meta_fails {
            return Err(down());
        }
        self.inner.recording_meta(id)
    }

    fn get_entries(&self, id: &str, query: &Query) -> StoreResult<Vec<Event>> {
        self.inner.get_entries(id, query)
    }
}

fn quiet() -> Options {
    Options {
        flush_interval: QUIET,
        ..Options::default()
    }
}

fn wire() -> Options {
    Options {
        control_channel_mode: ControlChannelMode::Wire,
        ..quiet()
    }
}

fn redacting(pattern: &str, options: Options) -> Options {
    Options {
        redactor: Some(make_redactor(&[pattern]).expect("pattern")),
        ..options
    }
}

async fn started(options: Options) -> (Arc<Flaky>, SessionLogger) {
    let store = Arc::new(Flaky::default());
    let logger = SessionLogger::new(store.clone(), options).expect("options");
    logger.start(ID).await.expect("start");
    (store, logger)
}

fn entries(store: &Flaky, event: &str) -> Vec<Event> {
    let query = Query {
        limit: 500,
        event: Some(event.to_owned()),
        ..Query::default()
    };
    store.get_entries(ID, &query).expect("entries")
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[tokio::test]
async fn a_send_is_redacted_in_text_and_bytes() {
    let (store, logger) = started(redacting(r"secret\w+", quiet())).await;
    logger.log_send("login secretpass\r").await.expect("log");
    logger.flush().await.expect("flush");
    let sends = entries(&store, "send");
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0]["data"]["keys"], "login [REDACTED]\r");
    assert_eq!(
        sends[0]["data"]["bytes_b64"],
        STANDARD.encode("login [REDACTED]\r")
    );
}

#[tokio::test]
async fn a_masked_send_records_only_its_length() {
    let (store, logger) = started(quiet()).await;
    logger.log_send_masked(9).await.expect("log");
    logger.flush().await.expect("flush");
    let want = json!({"keys": "***", "bytes_b64": "Kioq", "masked": true, "byte_count": 9});
    assert_eq!(entries(&store, "send")[0]["data"], want);
}

#[tokio::test]
async fn a_screen_is_logged_with_its_raw_bytes() {
    let (store, logger) = started(quiet()).await;
    let snapshot = Snapshot {
        screen: "hello".into(),
        screen_hash: "h".into(),
        cols: 80,
        rows: 25,
        term: "ANSI".into(),
        prompt_detected: Some(PromptDetection {
            prompt_id: "p".into(),
            is_idle: true,
            kv_data: Some(map(json!({"a": "b"}))),
            ..PromptDetection::default()
        }),
        ..Snapshot::default()
    };
    logger
        .log_screen(&snapshot, &[0xC9, 0xCD])
        .await
        .expect("log");
    logger.flush().await.expect("flush");
    let want = json!({
        "screen": "hello", "screen_hash": "h", "cursor": {"x": 0, "y": 0},
        "cols": 80, "rows": 25, "term": "ANSI", "cursor_at_end": false,
        "has_trailing_space": false, "raw_tail": "", "captured_at": 0.0,
        "prompt_detected":
            {"prompt_id": "p", "input_type": "", "is_idle": true, "kv_data": {"a": "b"}},
        "raw": "╔═", "raw_bytes_b64": STANDARD.encode([0xC9, 0xCD]),
    });
    assert_eq!(entries(&store, "read")[0]["data"], want);
}

#[tokio::test]
async fn wire_traffic_is_logged_only_in_wire_mode() {
    for (options, want) in [(quiet(), 0), (wire(), 1)] {
        let (store, logger) = started(options).await;
        let ping = map(json!({"type": "ping"}));
        logger
            .log_wire(Direction::Send, "chunk")
            .await
            .expect("log");
        logger
            .log_control(Direction::Recv, &ping)
            .await
            .expect("log");
        logger.flush().await.expect("flush");
        let sent = entries(&store, "wire_send");
        assert_eq!(sent.len(), want);
        assert_eq!(entries(&store, "control_recv").len(), want);
        assert!(sent.iter().all(|entry| entry["data"]["text"] == "chunk"));
    }
}

#[tokio::test]
async fn a_context_is_attached_until_cleared() {
    let (store, logger) = started(quiet()).await;
    logger.set_context([("game", "tw2002")]);
    logger.log_event("custom", &Map::new()).await.expect("log");
    logger.clear_context();
    logger.log_event("custom", &Map::new()).await.expect("log");
    logger.flush().await.expect("flush");
    let got = entries(&store, "custom");
    assert_eq!(got[0]["ctx"], json!({"game": "tw2002"}));
    assert!(!got[1].contains_key("ctx"));
}

#[tokio::test]
async fn the_quota_drops_what_follows_the_entry_that_crosses_it() {
    let store = Arc::new(Flaky::default());
    let options = Options {
        max_bytes: 10,
        ..quiet()
    };
    let logger = SessionLogger::new(store.clone(), options).expect("options");
    logger.buffer.adopt(ID);
    assert!(!logger.quota_reached());
    for _ in 0..3 {
        logger.log_event("e", &Map::new()).await.expect("log");
    }
    logger
        .log_screen_frame(&map(json!({"type": "snapshot"})), b"$ ")
        .await
        .expect("log");
    logger.log_send_masked(3).await.expect("log");
    logger.flush().await.expect("flush");
    assert_eq!(entries(&store, "").len(), 1);
    assert!(logger.quota_reached() && logger.buffer.has_warned());
}

#[tokio::test]
async fn nothing_is_redacted_past_the_quota() {
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    let redactor: Redactor = Box::new(move |text| {
        counter.fetch_add(1, Ordering::SeqCst);
        text.to_owned()
    });
    let (store, logger) = started(Options {
        max_bytes: 1,
        redactor: Some(redactor),
        ..wire()
    })
    .await;
    let data = map(json!({"d": "dropped"}));
    logger.log_event("dropped", &data).await.expect("log");
    logger
        .log_control(Direction::Send, &data)
        .await
        .expect("log");
    logger
        .log_wire(Direction::Send, "dropped")
        .await
        .expect("log");
    logger.log_send("dropped").await.expect("log");
    logger
        .log_screen(&Snapshot::default(), b"dropped")
        .await
        .expect("log");
    logger.flush().await.expect("flush");
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    assert_eq!(entries(&store, "").len(), 1, "log_start only");
}

#[tokio::test]
async fn asking_about_the_quota_spends_no_warning() {
    let (_store, logger) = started(Options {
        max_bytes: 1 << 20,
        ..quiet()
    })
    .await;
    assert!(!logger.quota_reached());
    logger.buffer.set_bytes_written((1 << 20) - 1);
    assert!(!logger.quota_reached());
    logger.buffer.set_bytes_written(1 << 20);
    assert!(logger.quota_reached());
    assert!(!logger.buffer.has_warned());
    // The check a racing writer meets under the lock.
    assert!(!logger.buffer.push("late", Value::Null).expect("push"));
    assert_eq!(logger.buffer.held(), (0, 0));

    let (_store, unlimited) = started(quiet()).await;
    unlimited.buffer.set_bytes_written(1 << 40);
    assert!(!unlimited.quota_reached());
}

#[tokio::test]
async fn a_full_batch_is_flushed() {
    let (store, logger) = started(Options {
        batch_size: 2,
        ..quiet()
    })
    .await;
    logger.log_event("e", &Map::new()).await.expect("log");
    assert_eq!(entries(&store, "e").len(), 0);
    logger.log_event("e", &Map::new()).await.expect("log");
    assert_eq!(entries(&store, "e").len(), 2);
    assert_eq!(logger.buffer.held(), (0, 0));
}

#[tokio::test]
async fn a_failed_flush_keeps_the_entries_in_order() {
    let (store, logger) = started(quiet()).await;
    store.set_failing(true);
    for n in 0..3 {
        let data = map(json!({"n": n}));
        logger.log_event("e", &data).await.expect("log");
        logger.flush().await.expect_err("the store is down");
    }
    assert_eq!(logger.buffer.held().0, 3);
    logger.stop().await.expect_err("the store is down");
    store.set_failing(false);
    logger.stop().await.expect("stop again");
    let numbers: Vec<_> = entries(&store, "e")
        .iter()
        .map(|entry| entry["data"]["n"].clone())
        .collect();
    assert_eq!(json!(numbers), json!([0, 1, 2]));
    assert_eq!(entries(&store, "log_stop").len(), 1);
    assert_eq!(logger.buffer.held(), (0, 0));
}

#[tokio::test]
async fn the_periodic_flush_survives_a_failing_store() {
    let (store, logger) = started(Options {
        flush_interval: Duration::from_millis(5),
        ..quiet()
    })
    .await;
    store.set_failing(true);
    logger.log_event("e", &Map::new()).await.expect("log");
    let twice = async {
        while store.failures.load(Ordering::SeqCst) < 2 {
            store.failed.notified().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), twice)
        .await
        .expect("the flush is retried");
    store.set_failing(false);
    logger.stop().await.expect("stop");
    assert_eq!(entries(&store, "e").len(), 1);
}

#[tokio::test]
async fn dropping_a_logger_ends_its_periodic_flush() {
    let (_store, logger) = started(quiet()).await;
    let buffer = Arc::downgrade(&logger.buffer);
    drop(logger);
    let gone = async {
        while buffer.strong_count() > 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), gone)
        .await
        .expect("the task is gone");
}

#[tokio::test]
async fn start_reports_what_the_store_says() {
    let blocked = Arc::new(LocalFileStore::new("/dev/null/nope"));
    let logger = SessionLogger::new(blocked, Options::default()).expect("options");
    assert!(matches!(
        logger.start("s").await,
        Err(SessionLogError::Store(_))
    ));

    let store = Arc::new(Flaky {
        meta_fails: true,
        ..Flaky::default()
    });
    let logger = SessionLogger::new(store, Options::default()).expect("options");
    let error = logger.start("s").await.expect_err("no meta");
    assert!(error.to_string().contains("store down"));
}

#[tokio::test]
async fn stopping_what_was_never_started_does_nothing() {
    let store = Arc::new(Flaky::default());
    let logger = SessionLogger::new(store.clone(), Options::default()).expect("options");
    logger.stop().await.expect("stop");
    assert_eq!(entries(&store, "").len(), 0);
}

#[tokio::test]
async fn values_nested_in_a_prompt_are_redacted() {
    let (store, logger) = started(redacting("token", quiet())).await;
    let kv = json!({"s": "token", "list": ["token", 1, {"inner": "token"}], "n": 2});
    let snapshot = Snapshot {
        prompt_detected: Some(PromptDetection {
            kv_data: Some(map(kv)),
            ..PromptDetection::default()
        }),
        ..Snapshot::default()
    };
    logger.log_screen(&snapshot, b"").await.expect("log");
    logger.flush().await.expect("flush");
    assert_eq!(
        entries(&store, "read")[0]["data"]["prompt_detected"]["kv_data"],
        json!({"s": "[REDACTED]", "list": ["[REDACTED]", 1, {"inner": "[REDACTED]"}], "n": 2})
    );
}

#[tokio::test]
async fn a_start_names_the_instance() {
    let (store, _logger) = started(Options {
        instance: Some("inst-7".into()),
        ..quiet()
    })
    .await;
    let start = entries(&store, "log_start");
    assert_eq!(start.len(), 1);
    let data = start[0]["data"].as_object().expect("data");
    assert_eq!(instance(data), Some("inst-7"));

    let (store, _logger) = started(quiet()).await;
    let start = entries(&store, "log_start");
    let data = start[0]["data"].as_object().expect("data");
    assert!(!data.contains_key(INSTANCE_KEY));
}

#[tokio::test]
async fn a_resume_token_is_masked_by_its_key() {
    let (store, logger) = started(redacting(r"secret\w*", wire())).await;
    let frame = map(json!({"type": "resume", "token": "rt_1", "player_id": 2}));
    logger
        .log_control(Direction::Recv, &frame)
        .await
        .expect("log");
    logger.flush().await.expect("flush");
    let control = &entries(&store, "control_recv")[0]["data"]["control"];
    assert_eq!(control["token"], SENSITIVE_KEY_MARKER);
    assert_eq!(control["player_id"], 2);
}

#[tokio::test]
async fn a_deep_payload_is_cut_off_with_or_without_a_redactor() {
    let deep = (0..100).fold(json!("secretDeep"), |inner, _| json!({"a": inner}));
    let payload = map(json!({"payload": deep}));
    for options in [redacting(r"secret\w*", wire()), wire()] {
        let (store, logger) = started(options).await;
        logger
            .log_control(Direction::Recv, &payload)
            .await
            .expect("log");
        logger.log_event("deep", &payload).await.expect("log");
        logger.flush().await.expect("flush");
        let text = serde_json::to_string(&entries(&store, "")).expect("json");
        assert!(!text.contains("secretDeep"));
        assert_eq!(text.matches(DEPTH_LIMIT_MARKER).count(), 2);
    }
}

#[test]
fn options_are_checked() {
    let build = |options| SessionLogger::new(Arc::new(InMemoryStore::new()), options);
    for (options, name) in [
        (
            Options {
                flush_interval: Duration::ZERO,
                ..Options::default()
            },
            "flush_interval",
        ),
        (
            Options {
                flush_interval: MAX_FLUSH_INTERVAL + Duration::from_nanos(1),
                ..Options::default()
            },
            "flush_interval",
        ),
        (
            Options {
                batch_size: 0,
                ..Options::default()
            },
            "batch_size",
        ),
        (
            Options {
                batch_size: MAX_BATCH_SIZE + 1,
                ..Options::default()
            },
            "batch_size",
        ),
    ] {
        let error = build(options).expect_err(name);
        assert!(error.to_string().starts_with(&format!("invalid {name}")));
    }
    assert!(build(Options {
        flush_interval: MAX_FLUSH_INTERVAL,
        batch_size: MAX_BATCH_SIZE,
        ..Options::default()
    })
    .is_ok());
}

#[test]
fn a_mode_is_read_by_name() {
    assert_eq!("wire".parse(), Ok(ControlChannelMode::Wire));
    assert_eq!("exclude".parse(), Ok(ControlChannelMode::default()));
    let error = "Wire".parse::<ControlChannelMode>().expect_err("case");
    assert_eq!(error.to_string(), "unknown control channel mode \"Wire\"");
}

#[tokio::test]
async fn an_entry_no_store_could_read_back_is_refused_alone() {
    let (store, logger) = started(quiet()).await;
    logger.log_event("before", &Map::new()).await.expect("log");
    let huge = map(json!({"d": "x".repeat(MAX_LINE_BYTES)}));
    assert!(matches!(
        logger.log_event("huge", &huge).await,
        Err(SessionLogError::EntryTooLarge { size }) if size > MAX_LINE_BYTES
    ));
    logger.stop().await.expect("stop");
    let names: Vec<_> = entries(&store, "")
        .into_iter()
        .map(|entry| entry["event"].clone())
        .collect();
    assert_eq!(json!(names), json!(["log_start", "before", "log_stop"]));
}

#[tokio::test]
async fn the_buffer_is_bounded_while_the_store_is_down() {
    let (store, logger) = started(quiet()).await;
    store.set_failing(true);
    for _ in 0..MAX_BUFFERED_EVENTS {
        logger.buffer.push("e", Value::Null).expect("room");
    }
    assert!(matches!(
        logger.log_event("e", &Map::new()).await,
        Err(SessionLogError::BufferFull)
    ));
    store.set_failing(false);
    logger.flush().await.expect("flush");
    logger
        .log_event("e", &Map::new())
        .await
        .expect("room again");

    // By size as well as by number.
    let big = Value::String("x".repeat(MAX_LINE_BYTES / 2));
    let pushed = (0..20)
        .take_while(|_| logger.buffer.push("big", big.clone()).is_ok())
        .count();
    assert_eq!(pushed, 7);
    assert!(logger.buffer.held().1 <= MAX_BUFFERED_BYTES);
}

#[cfg(unix)]
#[tokio::test]
async fn a_recording_file_is_readable_by_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(LocalFileStore::new(dir.path().join("rec")));
    let logger = SessionLogger::new(store.clone(), quiet()).expect("options");
    logger.start(ID).await.expect("start");
    logger.log_send("ls\r").await.expect("log");
    logger.stop().await.expect("stop");
    let path = store.get_path(ID).expect("path").expect("a file");
    let mode = std::fs::metadata(&path).expect("metadata").permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    let text = std::fs::read_to_string(&path).expect("read");
    assert_eq!(text.lines().count(), 3);
}

#[test]
fn a_logger_shows_no_secret() {
    let options = redacting("hunter2", quiet());
    assert!(!format!("{options:?}").contains("hunter2"));
    let logger = SessionLogger::new(Arc::new(InMemoryStore::new()), options).expect("options");
    assert!(!format!("{logger:?}").contains("hunter2"));
}
