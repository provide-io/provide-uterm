// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the recording stores: the two agree, pages are bounded, and
//! no file content makes a read panic.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use proptest::prelude::*;
use provide_uterm::recording::{Event, InMemoryStore, LocalFileStore, Query, Store, MAX_LIMIT};
use serde_json::json;

fn event() -> impl Strategy<Value = Event> {
    ("[ab]", "\\PC{0,20}", any::<i64>()).prop_map(|(name, text, n)| {
        let value = json!({"ts": 1.5, "event": name, "data": {"text": text, "n": n}});
        value.as_object().cloned().unwrap_or_default()
    })
}

fn query() -> impl Strategy<Value = Query> {
    (
        any::<i64>(),
        proptest::option::of(-3i64..12),
        proptest::option::of("[abc]?"),
    )
        .prop_map(|(limit, offset, event)| Query {
            limit,
            offset,
            event,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn file_and_memory_stores_agree(
        events in proptest::collection::vec(event(), 0..10),
        query in query(),
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = LocalFileStore::new(dir.path());
        let memory = InMemoryStore::new();
        file.append_events("s", &events).expect("append");
        memory.append_events("s", &events).expect("append");
        let from_file = file.get_entries("s", &query).expect("file");
        let from_memory = memory.get_entries("s", &query).expect("memory");
        prop_assert!(from_memory.len() <= MAX_LIMIT);
        prop_assert_eq!(&from_file, &from_memory);
        let size = file.recording_meta("s").expect("meta").size_bytes;
        if !events.is_empty() {
            prop_assert_eq!(size, memory.recording_meta("s").expect("meta").size_bytes);
        }
    }

    #[test]
    fn any_file_content_reads_without_panic(
        content in proptest::collection::vec(any::<u8>(), 0..512),
        query in query(),
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("s.jsonl"), &content).expect("write");
        let file = LocalFileStore::new(dir.path());
        let entries = file.get_entries("s", &query).expect("entries");
        prop_assert!(entries.len() <= MAX_LIMIT);
        file.start_session("s", &json!({"instance": "i"}).as_object().cloned().unwrap_or_default())
            .expect("start");
    }

    #[test]
    fn any_session_id_stays_inside_the_directory(sid in "\\PC{0,40}") {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = LocalFileStore::new(dir.path().join("rec"));
        let rec = dir.path().join("rec");
        if file.append_events(&sid, &[Event::new()]).is_ok() {
            let path = file.get_path(&sid).expect("path").expect("exists");
            prop_assert_eq!(path.parent(), Some(rec.as_path()));
            prop_assert!(!sid.contains(['.', '/', '\\', '\0']));
        }
        prop_assert!(std::fs::read_dir(dir.path()).map_or(0, Iterator::count) <= 1);
    }
}
