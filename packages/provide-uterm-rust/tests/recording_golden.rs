// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stores, held to what `CPython`'s stores return for one lifecycle. The
//! corpora are the Go and TypeScript ports', read in place.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use provide_uterm::recording::{
    normalize_limit, Event, InMemoryStore, LocalFileStore, NullStore, Query, Store,
};
use serde_json::{json, Value};

const CORPORA: [&str; 2] = [
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-go/recording/testdata/recording_golden.json"
    ),
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/recording_golden.json"
    ),
];

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("golden json")
}

fn array(value: &Value) -> &[Value] {
    value.as_array().expect("array")
}

/// Strips the lifecycle timestamps the generator strips.
fn normalise(entries: Vec<Event>) -> Value {
    entries
        .into_iter()
        .map(|mut e| {
            if matches!(e["event"].as_str(), Some("log_start" | "log_stop")) {
                e.shift_remove("ts");
            }
            Value::Object(e)
        })
        .collect()
}

fn events(golden: &Value) -> Vec<Event> {
    array(&golden["events"])
        .iter()
        .map(|e| e.as_object().expect("event").clone())
        .collect()
}

fn corpus_metadata() -> serde_json::Map<String, Value> {
    json!({"kind": "corpus"})
        .as_object()
        .expect("object")
        .clone()
}

#[test]
fn queries() {
    for path in CORPORA {
        let golden = load(path);
        let dir = tempfile::tempdir().expect("tempdir");
        let memory = InMemoryStore::new();
        let file = LocalFileStore::new(dir.path());
        let stores: [(&str, &dyn Store); 2] = [("memory", &memory), ("file", &file)];
        for (_, store) in stores {
            store
                .start_session("s1", &corpus_metadata())
                .expect("start");
            store.append_events("s1", &events(&golden)).expect("append");
        }
        let queries = array(&golden["queries"]);
        assert_eq!(queries.len(), 14, "{path}");
        for case in queries {
            let query = Query {
                limit: case["limit"].as_i64().expect("limit"),
                offset: case["offset"].as_i64(),
                event: case["event"].as_str().map(str::to_owned),
            };
            for (name, store) in stores {
                let got = normalise(store.get_entries("s1", &query).expect("entries"));
                assert_eq!(got, case[name], "{path}: {name} {query:?}");
            }
        }
        for (name, store) in stores {
            store.end_session("s1").expect("end");
            let got = normalise(store.get_entries("s1", &Query::default()).expect("entries"));
            assert_eq!(got, golden[format!("{name}_after_end")], "{path}: {name}");
        }
        let limits = array(&golden["limits"]);
        assert_eq!(limits.len(), 10);
        for case in limits {
            let input = case["input"].as_i64().expect("input");
            assert_eq!(
                Value::from(normalize_limit(input)),
                case["normalized"],
                "{input}"
            );
        }
    }
}

fn meta_json(store: &dyn Store, sid: &str) -> Value {
    serde_json::to_value(store.recording_meta(sid).expect("meta")).expect("json")
}

#[test]
fn meta() {
    for path in CORPORA {
        let golden = load(path);
        let deterministic = InMemoryStore::new();
        deterministic
            .append_events("s1", &events(&golden))
            .expect("append");
        assert_eq!(
            meta_json(&deterministic, "s1"),
            golden["deterministic_meta"],
            "{path}"
        );
        assert_eq!(
            meta_json(&InMemoryStore::new(), "nosuch"),
            golden["memory_meta_missing"]
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let file = LocalFileStore::new(dir.path());
        file.start_session("s1", &corpus_metadata()).expect("start");
        let exists = meta_json(&file, "s1");
        let mut keys: Vec<&String> = exists.as_object().expect("object").keys().collect();
        keys.sort();
        assert_eq!(json!(keys), golden["file_meta_exists_keys"]);
        assert_eq!(meta_json(&file, "nosuch"), golden["file_meta_missing"]);

        assert_eq!(meta_json(&NullStore, "s1"), golden["null_meta"]);
        let entries = NullStore
            .get_entries("s1", &Query::default())
            .expect("entries");
        assert_eq!(normalise(entries), golden["null_entries"]);
    }
}
