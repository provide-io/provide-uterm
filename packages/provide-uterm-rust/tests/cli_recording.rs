// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a hosted session's recorder writes, against the corpora of the Go and
//! TypeScript ports, and what it does when the store does not play along.

#![allow(clippy::expect_used, clippy::panic)]

mod cli_recording_support;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use cli_recording_support::*;
use provide_uterm::bridge::{LinkError, Observer};
use provide_uterm::cli::{RecorderError, SessionRecorder};
use provide_uterm::hub::new_real_clock;
use provide_uterm::pycompat::loads;
use provide_uterm::recording::{InMemoryStore, Query, Store};
use provide_uterm::serverconfig::{ControlChannelMode, RecordingConfig};
use serde_json::{json, Map, Value};

fn corpus(path: &str) -> Value {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let text = std::fs::read_to_string(format!("{root}/{path}")).expect("golden");
    loads(&text).expect("json")
}

async fn replay(
    golden: &Value,
    name: &str,
    script: &Value,
    config: RecordingConfig,
    detector: bool,
) {
    let rig = Rig::started(config, detector);
    for step in script.as_array().expect("script") {
        rig.step(step);
    }
    let got = rig.end().await;
    let want = golden["recorded"][name].as_array().expect("recorded");
    // The corpora end where the script does.
    let got = got.get(..want.len()).unwrap_or(&got);
    for (index, (got, want)) in got.iter().zip(want).enumerate() {
        assert_eq!(got, want, "{name}[{index}]");
    }
    assert_eq!(got.len(), want.len(), "{name}");
}

#[tokio::test]
async fn a_session_is_recorded_as_the_reference_records_it() {
    let mut replayed = 0;
    for path in [
        "provide-uterm-go/cli/testdata/session_recording_golden.json",
        "provide-uterm-ts/testdata/session_recording_golden.json",
    ] {
        let golden = corpus(path);
        assert_eq!(golden["session_id"], ID);
        for name in golden["configs"].as_object().expect("configs").keys() {
            let mut config = config();
            match name.as_str() {
                "exclude" => {}
                "wire" => config.control_channel_mode = ControlChannelMode::Wire,
                "unredacted" => config.redact_sensitive = false,
                other => panic!("unknown configuration {other}"),
            }
            replay(&golden, name, &golden["script"], config, false).await;
            replayed += 1;
        }
        replay(
            &golden,
            "annotated",
            &golden["annotated_script"],
            config(),
            true,
        )
        .await;
        replayed += 1;
        for (name, script) in golden["dedupe_scripts"].as_object().into_iter().flatten() {
            let name = format!("dedupe_{name}");
            replay(&golden, &name, script, config(), true).await;
            replayed += 1;
        }
    }
    assert_eq!(replayed, 12);
}

#[tokio::test]
async fn an_attempt_that_fails_records_why() {
    let rig = Rig::started(config(), false);
    let error = LinkError::Transport("connection refused".to_owned());
    rig.recorder.attempt_ended(Some(&error));
    rig.recorder.settle().await;
    let entries = rig.entries();
    assert_eq!(names(&entries), ["log_start", "runtime_error", "log_stop"]);
    assert_eq!(entries[1]["data"], json!({"error": "connection refused"}));
}

#[tokio::test]
async fn nothing_is_recorded_unless_asked_for() {
    let rig = Rig::new(config(), true);
    rig.recorder.set_enabled(false);
    rig.recorder.attempt_started();
    rig.recorder.connected().expect("connected");
    rig.screen("Password: ");
    rig.input("x");
    rig.recorder.record_annotation(Map::new()).expect("ignored");
    rig.recorder.flush().await.expect("nothing to flush");
    assert_eq!(rig.end().await.len(), 0);

    // But the prompt was seen: what answers it is masked once recording is on.
    rig.recorder.set_enabled(true);
    rig.recorder.attempt_started();
    rig.input("hunter2\r");
    let entries = rig.end().await;
    assert_eq!(data_of(&entries, "send", "keys"), ["***"]);
}

#[tokio::test]
async fn a_batch_is_written_when_it_is_full_or_old() {
    let rig = Rig::started(
        RecordingConfig {
            flush_batch_size: 2,
            ..config()
        },
        false,
    );
    rig.input("a");
    rig.recorder.settle().await;
    assert_eq!(rig.names(), ["log_start"]);
    rig.input("b");
    rig.recorder.settle().await;
    assert_eq!(rig.names(), ["log_start", "send", "send"]);
    rig.input("c");
    rig.recorder.flush().await.expect("flush");
    assert_eq!(rig.names().len(), 4);

    let rig = Rig::started(
        RecordingConfig {
            flush_interval_s: 0.001,
            ..config()
        },
        false,
    );
    rig.input("a");
    let written = async {
        while rig.names().len() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(WAIT, written).await.expect("in time");
}

#[tokio::test]
async fn settings_a_logger_would_refuse_are_brought_into_range() {
    for (interval, size) in [
        (f64::NAN, 0),
        (0.0, -1),
        (-1.0, i64::MIN),
        (f64::INFINITY, i64::MAX),
        (f64::MIN_POSITIVE, 1),
    ] {
        let config = RecordingConfig {
            flush_interval_s: interval,
            flush_batch_size: size,
            max_bytes: 0,
            ..config()
        };
        let rig = Rig::started(config, false);
        rig.input("a");
        assert_eq!(names(&rig.end().await), ["log_start", "send", "log_stop"]);
    }
}

#[tokio::test]
async fn a_full_recording_takes_no_more_and_draws_no_screens() {
    let config = RecordingConfig {
        max_bytes: 1,
        screen_interval_s: 1.0,
        ..config()
    };
    let rig = Rig::started(config, false);
    rig.recorder.settle().await;
    rig.input("a");
    rig.term("b");
    rig.clock.set_monotonic(5.0);
    let settled = rig
        .recorder
        .record_settled_screen(&|| panic!("drawn for nothing"));
    settled.expect("settled");
    assert_eq!(names(&rig.end().await), ["log_start", "log_stop"]);
}

#[tokio::test]
async fn a_store_that_cannot_start_leaves_the_session_unrecorded() {
    let rig = Rig::new(config(), false);
    rig.store.refuses_start.store(true, Ordering::SeqCst);
    rig.recorder.attempt_started();
    rig.input("a");
    rig.recorder.settle().await;
    rig.input("b");
    rig.recorder.flush().await.expect("nothing to flush");
    assert_eq!(rig.end().await.len(), 0);
    assert_eq!(rig.store.ended.load(Ordering::SeqCst), 0);

    rig.store.refuses_start.store(false, Ordering::SeqCst);
    rig.recorder.attempt_started();
    rig.input("c");
    assert_eq!(data_of(&rig.end().await, "send", "keys"), ["c"]);
}

#[tokio::test]
async fn a_refused_batch_ends_the_connection_and_is_written_later_in_order() {
    let config = RecordingConfig {
        flush_batch_size: 1,
        ..config()
    };
    let rig = Rig::started(config, true);
    rig.input("a");
    rig.recorder.settle().await;
    rig.store.refuse(true);
    // Nobody waits for the store, so the step it refuses succeeds.
    rig.input("b");
    rig.recorder.settle().await;
    let refused = rig.recorder.input_received("sudo").expect_err("refused");
    assert_eq!(refused.to_string(), "disk full");
    // Every step tells of it, and records nothing.
    let frame = object(&json!({"type": "snapshot", "screen": "Password: "}));
    assert!(rig.recorder.connected().is_err());
    assert!(rig.recorder.frame_sent("x", &frame).is_err());
    assert!(rig.recorder.wire_received("x").is_err());
    assert!(rig.recorder.control_received(&frame).is_err());
    assert!(rig.recorder.record_settled_screen(&|| None).is_err());
    let annotated = rig.recorder.record_annotation(Map::new());
    assert!(matches!(annotated, Err(RecorderError::Store(_))));
    assert!(matches!(
        rig.recorder.flush().await,
        Err(RecorderError::Store(_))
    ));
    rig.store.refuse(false);
    rig.recorder.flush().await.expect("accepted");
    // Not masked: the refused screen never became the last one.
    rig.input("\rsudo c");
    let entries = rig.end().await;
    assert_eq!(data_of(&entries, "send", "keys"), ["a", "b", "\rsudo c"]);
    assert_eq!(
        entries[4]["data"]["span"],
        json!({"from_seq": 3, "to_seq": 3})
    );
}

#[tokio::test]
async fn an_unclosed_recording_is_closed_before_the_next_starts() {
    let rig = Rig::started(config(), false);
    rig.input("a");
    rig.end_refused().await;
    rig.recorder.flush().await.expect("no recording is open");
    rig.store.refuse(false);
    rig.recorder.attempt_started();
    rig.input("b");
    let entries = rig.end().await;
    let names = names(&entries);
    assert_eq!(
        names,
        [
            "log_start",
            "send",
            "log_stop",
            "log_start",
            "send",
            "log_stop"
        ]
    );
    assert_eq!(data_of(&entries, "send", "keys"), ["a", "b"]);
}

#[tokio::test]
async fn what_still_cannot_be_written_is_dropped_not_mixed_in() {
    let rig = Rig::started(config(), false);
    rig.input("a");
    rig.end_refused().await;
    rig.recorder.settle().await;
    rig.store.refuse(false);
    rig.recorder.attempt_started();
    rig.input("b");
    assert_eq!(data_of(&rig.end().await, "send", "keys"), ["b"]);
}

#[tokio::test]
async fn an_unclosed_recording_is_closed_when_the_next_is_not_recorded() {
    let rig = Rig::started(config(), false);
    rig.input("a");
    rig.end_refused().await;
    rig.store.refuse(false);
    rig.recorder.set_enabled(false);
    rig.recorder.attempt_started();
    assert_eq!(names(&rig.end().await), ["log_start", "send", "log_stop"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_waits_does_not_hold_up_the_session() {
    let config = RecordingConfig {
        flush_batch_size: 1,
        control_channel_mode: ControlChannelMode::Wire,
        ..config()
    };
    let rig = Rig::started(config, false);
    rig.recorder.settle().await;
    rig.store.block(true);
    rig.recorder.connected().expect("connected");
    for n in 0..20 {
        rig.recorder.wire_received(&n.to_string()).expect("wire");
    }
    rig.screen("$ ");
    rig.input("x");
    assert_eq!(rig.names(), ["log_start"]);
    rig.store.block(false);
    let entries = rig.end().await;
    let mut want = vec!["log_start", "runtime_started"];
    want.extend(["wire_recv"; 20]);
    want.extend(["wire_send", "read", "send", "log_stop"]);
    assert_eq!(names(&entries), want);
    let texts: Vec<String> = (0..20).map(|n| n.to_string()).collect();
    assert_eq!(data_of(&entries, "wire_recv", "text"), texts);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_never_comes_back_ends_the_connection() {
    let config = RecordingConfig {
        flush_batch_size: 1,
        redact_sensitive: false,
        ..config()
    };
    let rig = Rig::started(config, false);
    rig.recorder.settle().await;
    rig.store.block(true);
    let large = "x".repeat(1024 * 1024);
    let refused = (0..100).find_map(|_| rig.recorder.input_received(&large).err());
    let refused = refused.expect("the queue has an end").to_string();
    assert_eq!(refused, RecorderError::Behind.to_string());
    rig.store.block(false);
    rig.recorder.settle().await;
    rig.input("again");
}

#[tokio::test(flavor = "multi_thread")]
async fn recording_from_everywhere_loses_nothing() {
    const EACH: usize = 50;
    let config = RecordingConfig {
        flush_batch_size: 3,
        flush_interval_s: 0.001,
        ..config()
    };
    let rig = Arc::new(Rig::started(config, false));
    let mut tasks = tokio::task::JoinSet::new();
    for kind in 0..4 {
        let rig = Arc::clone(&rig);
        tasks.spawn(async move {
            for n in 0..EACH {
                match kind {
                    0 => rig.input(&n.to_string()),
                    1 => rig.screen(&n.to_string()),
                    2 => {
                        let data = object(&json!({"n": n}));
                        rig.recorder.record_annotation(data).expect("annotation");
                    }
                    _ => rig.recorder.flush().await.expect("flush"),
                }
                tokio::task::yield_now().await;
            }
        });
    }
    tasks.join_all().await;
    let entries = rig.end().await;
    for (event, want) in [
        ("send", EACH),
        ("read", EACH),
        ("annotation", EACH),
        ("log_stop", 1),
    ] {
        let got = entries.iter().filter(|e| e["event"] == event).count();
        assert_eq!(got, want, "{event}");
    }
}

#[tokio::test]
async fn a_reused_id_does_not_inherit_a_recording() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let recorder = || {
        let store = Arc::clone(&store);
        let recorder = SessionRecorder::new(ID, store, config(), None, new_real_clock());
        let recorder = recorder.expect("recorder");
        recorder.set_enabled(true);
        recorder
    };
    let attempt = async |recorder: &SessionRecorder, keys: &str| {
        recorder.attempt_started();
        recorder.input_received(keys).expect("input");
        recorder.attempt_ended(None);
        recorder.settle().await;
        let entries = store.get_entries(ID, &Query::default()).expect("entries");
        let entries: Vec<Value> = entries.into_iter().map(Value::Object).collect();
        data_of(&entries, "send", "keys")
    };
    let alice = recorder();
    attempt(&alice, "alice-1").await;
    assert_eq!(attempt(&alice, "alice-2").await, ["alice-1", "alice-2"]);
    // The same session after a restart goes on.
    let again = recorder().with_instance(alice.instance());
    assert_eq!(attempt(&again, "alice-3").await.len(), 3);
    let bob = recorder();
    assert_ne!(alice.instance(), bob.instance());
    assert_eq!(attempt(&bob, "bob").await, ["bob"]);
}

#[tokio::test]
async fn a_retired_recorder_writes_nothing_more() {
    let rig = Rig::started(config(), false);
    rig.input("a");
    rig.recorder.flush().await.expect("flush");
    rig.input("b");
    rig.recorder.retire();
    assert_eq!(names(&rig.end().await), ["log_start", "send"]);
    rig.recorder.attempt_started();
    rig.input("c");
    assert_eq!(names(&rig.end().await), ["log_start", "send"]);
    assert_eq!(rig.store.ended.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_dropped_recorder_closes_its_recording() {
    let rig = Rig::started(config(), false);
    rig.input("a");
    let Rig {
        recorder, store, ..
    } = rig;
    drop(recorder);
    let closed = async {
        while store.ended.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(WAIT, closed).await.expect("in time");
    assert_eq!(
        store
            .get_entries(ID, &Query::default())
            .expect("entries")
            .len(),
        3
    );
}

#[test]
fn a_recorder_needs_a_runtime() {
    let store = Arc::new(InMemoryStore::new());
    let recorder = SessionRecorder::new(ID, store, config(), None, new_real_clock());
    assert!(matches!(recorder.err(), Some(RecorderError::NoRuntime)));
}
