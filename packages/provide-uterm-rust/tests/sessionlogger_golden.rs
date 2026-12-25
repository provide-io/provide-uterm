// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What `CPython`'s `SessionLogger` writes, entry by entry. The Go port's copy
//! of the corpus is replayed, and held equal to the TypeScript one it is
//! generated as.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use provide_uterm::recording::{InMemoryStore, Query, Store};
use provide_uterm::redaction::make_redactor;
use provide_uterm::sessionlogger::{ControlChannelMode, Direction, Options, SessionLogger};
use serde_json::{json, Map, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/sessionlogger/testdata/session_logger_golden.json"
);
const TS_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/session_logger_golden.json"
);

fn corpus() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn map(value: &Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn options(mode: ControlChannelMode, patterns: &[&str]) -> Options {
    Options {
        control_channel_mode: mode,
        redactor: (!patterns.is_empty()).then(|| make_redactor(patterns).unwrap()),
        flush_interval: Duration::from_secs(3600),
        ..Options::default()
    }
}

async fn started(options: Options) -> (Arc<InMemoryStore>, SessionLogger) {
    let store = Arc::new(InMemoryStore::new());
    let logger = SessionLogger::new(store.clone(), options).unwrap();
    logger.start("s1").await.unwrap();
    (store, logger)
}

fn count(store: &InMemoryStore, event: Option<&str>) -> usize {
    let query = Query {
        limit: 500,
        event: event.map(str::to_owned),
        ..Query::default()
    };
    store.get_entries("s1", &query).unwrap().len()
}

/// The entries without what is fresh by design, as the generator strips them.
fn stripped(store: &InMemoryStore) -> Value {
    let query = Query {
        limit: 500,
        ..Query::default()
    };
    let entries = store.get_entries("s1", &query).unwrap();
    entries
        .into_iter()
        .map(|mut entry| {
            assert!(entry.shift_remove("ts").unwrap().is_number());
            if entry["event"] == "log_start" {
                assert!(entry["data"]["started_at"].is_number());
                entry.insert("data".to_owned(), json!({"stripped": true}));
            }
            Value::Object(entry)
        })
        .collect()
}

/// Equal as text too, so that key order and number spelling count.
fn assert_same(got: &Value, want: &Value, name: &str) {
    assert_eq!(got, want, "{name}");
    assert_eq!(got.to_string(), want.to_string(), "{name}");
}

/// The generator's fixed script.
async fn scripted(options: Options) -> Value {
    let (store, log) = started(options).await;
    let hello = map(&json!({"type": "hello"}));
    let ack = map(&json!({"type": "hello_ack"}));
    let screen = map(&json!({"screen": "hello", "cursor": {"x": 1}}));
    log.log_send("ls -la\r").await.unwrap();
    log.log_send_masked(8).await.unwrap();
    log.log_screen_frame(&screen, b"raw\xff").await.unwrap();
    log.log_event("custom", &map(&json!({"a": 1})))
        .await
        .unwrap();
    log.log_wire(Direction::Send, "wire out").await.unwrap();
    log.log_wire(Direction::Recv, "wire in").await.unwrap();
    log.log_control(Direction::Send, &hello).await.unwrap();
    log.log_control(Direction::Recv, &ack).await.unwrap();
    log.set_context([("worker", "w1"), ("n", "2")]);
    log.log_event("with_context", &Map::new()).await.unwrap();
    log.clear_context();
    log.log_event("without_context", &Map::new()).await.unwrap();
    log.flush().await.unwrap();
    log.stop().await.unwrap();
    stripped(&store)
}

#[test]
fn both_ports_hold_the_same_corpus() {
    let ours = std::fs::read(GOLDEN).unwrap();
    assert!(ours == std::fs::read(TS_GOLDEN).unwrap());
}

#[tokio::test]
async fn the_script_replays_in_every_mode() {
    let golden = corpus();
    for (name, mode, patterns, want) in [
        ("exclude_mode", ControlChannelMode::Exclude, &[][..], 8),
        ("wire_mode", ControlChannelMode::Wire, &[][..], 12),
        (
            "redacted",
            ControlChannelMode::Wire,
            &[r"secret\w*"][..],
            12,
        ),
    ] {
        assert_eq!(golden[name].as_array().unwrap().len(), want);
        let got = scripted(options(mode, patterns)).await;
        assert_same(&got, &golden[name], name);
    }
}

#[tokio::test]
async fn a_quota_smaller_than_the_start_records_nothing_else() {
    let (store, log) = started(Options {
        max_bytes: 1,
        ..options(ControlChannelMode::Exclude, &[])
    })
    .await;
    log.log_event("first", &map(&json!({"a": 1})))
        .await
        .unwrap();
    log.log_event("second", &map(&json!({"a": 2})))
        .await
        .unwrap();
    log.stop().await.unwrap();
    assert_same(&stripped(&store), &corpus()["quota"]["entries"], "quota");
}

/// The quota counts `len(json.dumps(record)) + 1`: compact JSON is so much
/// shorter that a port counting that would write a fourth entry.
#[tokio::test]
async fn the_quota_runs_out_at_the_same_entry() {
    let golden = &corpus()["quota_boundary"];
    let (store, log) = started(Options {
        max_bytes: golden["max_bytes"].as_u64().unwrap(),
        ..options(ControlChannelMode::Exclude, &[])
    })
    .await;
    for _ in 0..golden["attempts"].as_u64().unwrap() {
        log.log_event("e", &map(&golden["payload"])).await.unwrap();
    }
    log.stop().await.unwrap();
    let written = count(&store, Some("e"));
    assert_eq!(json!(written), golden["written"]);
}

#[tokio::test]
async fn a_batch_is_flushed_when_full() {
    let (store, log) = started(Options {
        batch_size: 2,
        ..options(ControlChannelMode::Exclude, &[])
    })
    .await;
    let golden = &corpus()["batch"];
    log.log_event("a", &Map::new()).await.unwrap();
    assert_eq!(json!(count(&store, None)), golden["after_one"]);
    log.log_event("b", &Map::new()).await.unwrap();
    assert_eq!(json!(count(&store, None)), golden["after_two"]);
}

#[tokio::test]
async fn caller_payloads_replay_redacted_and_verbatim() {
    let golden = &corpus()["payloads"];
    let calls = golden["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 9);
    let patterns: Vec<_> = golden["patterns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    for (name, patterns) in [("redacted", &patterns[..]), ("verbatim", &[])] {
        let (store, log) = started(options(ControlChannelMode::Wire, patterns)).await;
        for call in calls {
            let data = map(&call["data"]);
            if call["method"] == "event" {
                let event = call["name"].as_str().unwrap();
                log.log_event(event, &data).await.unwrap();
            } else {
                let direction = match call["direction"].as_str().unwrap() {
                    "send" => Direction::Send,
                    _ => Direction::Recv,
                };
                log.log_control(direction, &data).await.unwrap();
            }
        }
        log.stop().await.unwrap();
        assert_same(&stripped(&store), &golden[name], name);
    }
}
