// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Go port's unit tests (`recording_test.go`, `instance_test.go`,
//! `pyjson_test.go`), plus the limits this port adds.

use std::fs;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::*;

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        other => panic!("not an object: {other}"),
    }
}

fn events(names: &[&str]) -> Vec<Event> {
    names
        .iter()
        .enumerate()
        .map(|(i, name)| map(json!({"ts": i, "event": name, "data": {"i": i}})))
        .collect()
}

fn query(limit: i64, offset: Option<i64>, event: Option<&str>) -> Query {
    Query {
        limit,
        offset,
        event: event.map(str::to_owned),
    }
}

fn entries(s: &dyn Store, sid: &str, q: &Query) -> Vec<Event> {
    s.get_entries(sid, q).expect("entries")
}

fn lifecycle(s: &dyn Store, want_path: bool) {
    let sid = "sess-1";
    s.start_session(sid, &map(json!({"who": "test"})))
        .expect("start");
    s.append_events(sid, &events(&["output", "input", "output"]))
        .expect("append");
    s.end_session(sid).expect("end");

    let meta = s.recording_meta(sid).expect("meta");
    assert!(meta.exists && meta.size_bytes > 0 && meta.session_id == sid);

    let all = entries(s, sid, &Query::default());
    assert_eq!(all.len(), 5);
    assert_eq!(all[0]["event"], "log_start");
    assert_eq!(all[4]["event"], "log_stop");
    assert_eq!(all[0]["data"]["who"], "test");

    assert_eq!(entries(s, sid, &query(0, None, Some("output"))).len(), 2);
    assert_eq!(entries(s, sid, &query(5, Some(1), Some("output"))).len(), 1);
    let tail = entries(s, sid, &query(2, None, None));
    assert_eq!(tail.len(), 2);
    assert_eq!(tail[1]["event"], "log_stop");
    assert_eq!(entries(s, sid, &query(10_000, None, None)).len(), 5);
    assert_eq!(entries(s, sid, &query(-3, None, None)).len(), 1);
    assert_eq!(entries(s, sid, &query(i64::MIN, None, None)).len(), 1);
    assert_eq!(entries(s, sid, &query(0, Some(99), None)).len(), 0);
    assert_eq!(entries(s, sid, &query(0, Some(i64::MAX), None)).len(), 0);
    assert_eq!(entries(s, sid, &query(500, Some(-5), None)).len(), 5);

    assert_eq!(s.get_path(sid).expect("path").is_some(), want_path);
    assert!(!s.recording_meta("nope").expect("meta").exists);
    assert_eq!(entries(s, "nope", &Query::default()).len(), 0);
    assert!(s.get_path("nope").expect("path").is_none());
}

#[test]
fn local_file_store_lifecycle() {
    let dir = tempfile::tempdir().expect("tempdir");
    lifecycle(&LocalFileStore::new(dir.path()), true);
}

#[test]
fn in_memory_store_lifecycle() {
    lifecycle(&InMemoryStore::default(), false);
}

#[test]
fn append_without_start_reopens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path());
    s.append_events("cold", &events(&["output"]))
        .expect("append");
    assert_eq!(entries(&s, "cold", &Query::default()).len(), 1);
    s.end_session("never-started-other").expect("no-op");
}

#[test]
fn malformed_lines_are_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path());
    s.append_events("sess", &events(&["output"]))
        .expect("append");
    s.end_session("sess").expect("end");
    let path = dir.path().join("sess.jsonl");
    let mut text = fs::read(&path).expect("read");
    text.extend_from_slice(b"{malformed\nnull\n[1]\n\xff\xfe\n");
    fs::write(&path, text).expect("write");
    for offset in [None, Some(0)] {
        assert_eq!(entries(&s, "sess", &query(0, offset, None)).len(), 2);
    }
    let first = entries(&s, "sess", &query(1, Some(0), None));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["event"], "output");
}

#[test]
fn over_long_lines_are_refused_both_ways() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path());
    let big = map(json!({"data": "x".repeat(MAX_LINE_BYTES)}));
    assert!(matches!(
        s.append_events("s", &[big]),
        Err(RecordingError::LineTooLong)
    ));
    fs::write(dir.path().join("s.jsonl"), vec![b'x'; MAX_LINE_BYTES + 1]).expect("write");
    assert!(matches!(
        s.get_entries("s", &Query::default()),
        Err(RecordingError::LineTooLong)
    ));
}

#[test]
fn start_errors_when_the_directory_cannot_be_made() {
    let dir = tempfile::tempdir().expect("tempdir");
    let blocker = dir.path().join("block");
    fs::write(&blocker, b"").expect("write");
    let s = LocalFileStore::new(blocker.join("sub"));
    assert!(s.start_session("x", &Map::new()).is_err());
    assert!(s.append_events("x", &events(&["output"])).is_err());
}

#[cfg(unix)]
#[test]
fn start_errors_when_the_directory_is_a_dangling_link() {
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join("dangling");
    std::os::unix::fs::symlink(root.path().join("missing/target"), &dir).expect("symlink");
    assert!(LocalFileStore::new(dir)
        .start_session("x", &Map::new())
        .is_err());
}

#[test]
fn write_failure_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ro.jsonl");
    fs::write(&path, b"").expect("write");
    let read_only = fs::File::open(&path).expect("open");
    assert!(file::write_events(&read_only, &events(&["output"])).is_err());
}

#[test]
fn hostile_session_ids_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path().join("rec"));
    let long = "a".repeat(MAX_SESSION_ID_BYTES + 1);
    for sid in [
        "", ".", "..", "../x", "a/b", "a\\b", "a\0b", "a.b", "a\n", &long,
    ] {
        let bad = |r: Result<()>| matches!(r, Err(RecordingError::InvalidSessionId));
        assert!(bad(s.start_session(sid, &Map::new())), "{sid:?}");
        assert!(bad(s.append_events(sid, &[])), "{sid:?}");
        assert!(bad(s.end_session(sid)), "{sid:?}");
        assert!(bad(s.retire_session(sid)), "{sid:?}");
        assert!(s.recording_meta(sid).is_err(), "{sid:?}");
        assert!(s.get_entries(sid, &Query::default()).is_err(), "{sid:?}");
        assert!(s.get_path(sid).is_err(), "{sid:?}");
    }
    assert!(!dir.path().join("x.jsonl").exists());
}

#[test]
fn open_session_count_is_bounded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path()).with_max_open(1);
    s.append_events("a", &[]).expect("first");
    s.append_events("a", &[]).expect("same session again");
    assert!(matches!(
        s.append_events("b", &[]),
        Err(RecordingError::Full(_))
    ));
    s.end_session("a").expect("end");
    s.append_events("b", &[]).expect("room again");
}

#[test]
fn memory_store_event_cap() {
    let s = InMemoryStore::with_max_events(2);
    s.append_events("m", &events(&["a", "b"])).expect("fits");
    assert!(matches!(
        s.append_events("m", &events(&["c"])),
        Err(RecordingError::Full(_))
    ));
    assert!(s.end_session("m").is_err());
    assert_eq!(entries(&s, "m", &Query::default()).len(), 2);
}

#[test]
fn null_store() {
    let s = NullStore;
    s.start_session("x", &Map::new()).expect("start");
    s.append_events("x", &events(&["output"])).expect("append");
    s.end_session("x").expect("end");
    let meta = s.recording_meta("x").expect("meta");
    assert!(!meta.exists && meta.size_bytes == 0);
    assert_eq!(entries(&s, "x", &Query::default()).len(), 0);
    assert!(s.get_path("x").expect("path").is_none());
    retire(&s, "x").expect("no-op");
}

// --- instance isolation (instance_test.go) ---

fn record_one(s: &dyn Store, sid: &str, metadata: Value, text: &str) {
    s.start_session(sid, &map(metadata)).expect("start");
    s.append_events(
        sid,
        &[map(
            json!({"ts": 1.0, "event": "read", "data": {"text": text}}),
        )],
    )
    .expect("append");
    s.end_session(sid).expect("end");
}

fn read_texts(s: &dyn Store, sid: &str) -> Vec<String> {
    entries(s, sid, &query(500, None, Some("read")))
        .iter()
        .filter_map(|e| e["data"]["text"].as_str().map(str::to_owned))
        .collect()
}

fn both_stores(dir: &Path) -> [Box<dyn Store>; 2] {
    [
        Box::new(LocalFileStore::new(dir)),
        Box::new(InMemoryStore::new()),
    ]
}

#[test]
fn reused_id_new_instance_sees_none_of_the_old_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    for s in both_stores(dir.path()) {
        let sid = "pam-u-capture-7";
        record_one(&*s, sid, json!({"instance": "first"}), "alice-secret");
        record_one(&*s, sid, json!({"instance": "second"}), "bob-output");
        assert_eq!(read_texts(&*s, sid), ["bob-output"]);
    }
}

#[test]
fn start_without_instance_always_begins_afresh() {
    let dir = tempfile::tempdir().expect("tempdir");
    for s in both_stores(dir.path()) {
        record_one(&*s, "s", json!({}), "one");
        record_one(&*s, "s", json!({"instance": ""}), "two");
        record_one(&*s, "s", json!({"instance": 3}), "three");
        assert_eq!(read_texts(&*s, "s"), ["three"]);
    }
}

#[test]
fn same_instance_reconnecting_keeps_one_recording() {
    let dir = tempfile::tempdir().expect("tempdir");
    for s in both_stores(dir.path()) {
        record_one(&*s, "s", json!({"instance": "i1"}), "first-connection");
        record_one(&*s, "s", json!({"instance": "i1"}), "second-connection");
        assert_eq!(
            read_texts(&*s, "s"),
            ["first-connection", "second-connection"]
        );
    }
}

fn retired_files(dir: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(dir)
        .expect("read_dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("s.") && name != "s.jsonl"
        })
        .collect()
}

#[test]
fn old_file_is_kept_aside_not_served() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path());
    record_one(&s, "s", json!({"instance": "first"}), "old");
    record_one(&s, "s", json!({"instance": "second"}), "new");
    let retired = retired_files(dir.path());
    assert_eq!(retired.len(), 1);
    assert!(retired[0].to_string_lossy().ends_with(".jsonl"));
    assert!(fs::read_to_string(&retired[0])
        .expect("old")
        .contains("old"));
    assert!(!fs::read_to_string(dir.path().join("s.jsonl"))
        .expect("new")
        .contains("\"old\""));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&retired[0])
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn unreadable_recording_is_retired_not_appended_to() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("s.jsonl"), b"not json\n").expect("write");
    let s = LocalFileStore::new(dir.path());
    record_one(&s, "s", json!({"instance": "i1"}), "mine");
    let current = fs::read_to_string(dir.path().join("s.jsonl")).expect("read");
    assert!(!current.contains("not json"));
}

#[test]
fn handle_left_open_by_unended_instance_is_not_reused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path());
    s.start_session("s", &map(json!({"instance": "first"})))
        .expect("start");
    s.append_events(
        "s",
        &[map(json!({"event": "read", "data": {"text": "old"}}))],
    )
    .expect("append");
    record_one(&s, "s", json!({"instance": "second"}), "new");
    assert_eq!(read_texts(&s, "s"), ["new"]);
}

#[test]
fn retire_leaves_nothing_to_serve() {
    let dir = tempfile::tempdir().expect("tempdir");
    for s in both_stores(dir.path()) {
        s.start_session("s", &map(json!({"instance": "a"})))
            .expect("start");
        s.append_events(
            "s",
            &[map(json!({"event": "read", "data": {"text": "old"}}))],
        )
        .expect("append");
        retire(&*s, "s").expect("retire");
        assert_eq!(read_texts(&*s, "s").len(), 0);
        assert!(!s.recording_meta("s").expect("meta").exists);
        record_one(&*s, "s", json!({"instance": "a"}), "new");
        assert_eq!(read_texts(&*s, "s"), ["new"]);
    }
}

#[cfg(unix)]
#[test]
fn planted_symlink_is_never_continued_or_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let elsewhere = tempfile::tempdir().expect("tempdir");
    let target = elsewhere.path().join("elsewhere.jsonl");
    let planted = "{\"event\":\"log_start\",\"data\":{\"instance\":\"i1\"}}\n";
    fs::write(&target, planted).expect("write");
    std::os::unix::fs::symlink(&target, dir.path().join("s.jsonl")).expect("symlink");
    let s = LocalFileStore::new(dir.path());
    assert_eq!(entries(&s, "s", &Query::default()).len(), 0);
    assert!(!s.recording_meta("s").expect("meta").exists);
    assert!(s.get_path("s").expect("path").is_none());
    record_one(&s, "s", json!({"instance": "i1"}), "mine");
    assert_eq!(read_texts(&s, "s"), ["mine"]);
    assert_eq!(fs::read_to_string(&target).expect("target"), planted);
}

#[test]
fn overlong_first_line_is_never_continued() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pad = "x".repeat(64 * 1024);
    let old = format!(
        "{{\"event\":\"log_start\",\"data\":{{\"instance\":\"i1\",\"pad\":\"{pad}\"}}}}\n\
         {{\"ts\":1.0,\"event\":\"read\",\"data\":{{\"text\":\"old\"}}}}\n"
    );
    fs::write(dir.path().join("s.jsonl"), old).expect("write");
    let s = LocalFileStore::new(dir.path());
    record_one(&s, "s", json!({"instance": "i1"}), "new");
    assert_eq!(read_texts(&s, "s"), ["new"]);
}

// --- CPython sizes (pyjson_test.go; lengths read off CPython 3) ---

#[test]
fn py_json_size_matches_cpython() {
    let cases = [
        (json!({"a": [1, 2], "b": "é"}), 28),
        (json!({}), 2),
        (json!([]), 2),
        (json!("x"), 3),
        (
            json!({"s": "\u{2603} <&> \u{7f} \n \u{1f600}", "f": 1_791_443_079.202_993_2,
                   "i": -3, "n": null, "t": true, "e": [{}, []]}),
            113,
        ),
        (json!({"worker": "w1", "n": "2"}), 26),
    ];
    for (value, want) in cases {
        assert_eq!(py_json_size(&value), want, "{value}");
    }
}

#[test]
fn in_memory_meta_size_is_cpython_sized() {
    let s = InMemoryStore::new();
    s.append_events(
        "s1",
        &[map(json!({"ts": 1.5, "event": "e", "data": {"v": [0, 0]}}))],
    )
    .expect("append");
    // len('{"ts": 1.5, "event": "e", "data": {"v": [0, 0]}}') + 1
    assert_eq!(s.recording_meta("s1").expect("meta").size_bytes, 49);
}

#[test]
fn file_lines_are_json_dumps_lines() {
    let dir = tempfile::tempdir().expect("tempdir");
    let s = LocalFileStore::new(dir.path());
    s.append_events(
        "s",
        &[map(json!({"ts": 1.0, "event": "e", "data": {"t": "é"}}))],
    )
    .expect("append");
    assert_eq!(
        fs::read_to_string(dir.path().join("s.jsonl")).expect("read"),
        "{\"ts\": 1.0, \"event\": \"e\", \"data\": {\"t\": \"\\u00e9\"}}\n"
    );
}
