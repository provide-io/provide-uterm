// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` replay corpus committed by the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use provide_uterm::replay::{rebuild_raw_stream, replay_log, ReplayError, ReplayOptions};
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/replay_golden.json"
);

fn load() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn write_log(path: &Path, lines: &[String]) {
    std::fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
}

/// The settings behind each named playback in the generator.
fn options(name: &str) -> ReplayOptions {
    let mut options = ReplayOptions::default();
    let events = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
    match name {
        "real time" => {}
        "double speed" => options.speed = 2.0,
        "half speed" => options.speed = 0.5,
        "faster than the ceiling" => options.speed = 1000.0,
        "slower than the floor" => options.speed = 0.001,
        "zero" => options.speed = 0.0,
        "negative" => options.speed = -1.0,
        "stepping" => options.step = true,
        "only reads" => options.events = events(&["read"]),
        "an event that is not in the log" => options.events = events(&["keystroke"]),
        "every event named" => options.events = events(&["read", "screen", "write"]),
        other => panic!("unknown playback {other}"),
    }
    options
}

#[test]
fn playback_and_raw_stream() {
    let doc = load();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("session.jsonl");
    write_log(&log, &strings(&doc["log_lines"]));

    let raw = dir.path().join("raw.bin");
    rebuild_raw_stream(&log, &raw).unwrap();
    let want: Vec<u8> = doc["raw_stream"]["bytes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
        .collect();
    assert_eq!(std::fs::read(&raw).unwrap(), want);

    let playback = doc["playback"].as_array().unwrap();
    assert_eq!(playback.len(), 11);
    for case in playback {
        let slept = Rc::new(RefCell::new(Vec::new()));
        let prompts = Rc::new(RefCell::new(Vec::new()));
        let (s, p) = (Rc::clone(&slept), Rc::clone(&prompts));
        let mut options = options(case["name"].as_str().unwrap());
        options.sleep = Box::new(move |d| s.borrow_mut().push(d.as_secs_f64()));
        options.prompt = Box::new(move |prompt| {
            p.borrow_mut().push(prompt.to_owned());
            Ok(())
        });
        let mut out = Vec::new();
        replay_log(&log, &mut out, options).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            case["output"].as_str().unwrap(),
            "{case}"
        );
        assert_eq!(*prompts.borrow(), strings(&case["prompts"]), "{case}");
        let want: Vec<f64> = case["slept"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let slept = slept.borrow();
        assert_eq!(slept.len(), want.len(), "{case}");
        assert!(
            slept.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-8),
            "{case} {slept:?}"
        );
    }
}

/// The reference's exception name for a failure.
fn name(result: Result<(), ReplayError>) -> Option<&'static str> {
    result.err().map(|err| match err {
        ReplayError::Json { .. } => "JSONDecodeError",
        ReplayError::NotARecord { .. } => "AttributeError",
        other => panic!("unexpected {other}"),
    })
}

#[test]
fn hostile_lines() {
    let doc = load();
    // The corpus records the failure per case; these are the lines behind them.
    let lines = [
        ("corrupt json", "{not json"),
        (
            "data is a list",
            r#"{"event": "read", "ts": 1.0, "data": ["not", "a", "map"]}"#,
        ),
        (
            "data is a string",
            r#"{"event": "screen", "ts": 1.0, "data": "not a map"}"#,
        ),
        (
            "data is a string on an unwanted event",
            r#"{"event": "write", "ts": 1.0, "data": "not a map"}"#,
        ),
        ("a json null", "null"),
        ("a json array", "[]"),
        ("a json string", r#""just a string""#),
    ];
    assert_eq!(doc["hostile_lines"].as_object().unwrap().len(), lines.len());
    let dir = tempfile::tempdir().unwrap();
    for (case, line) in lines {
        let log = dir.path().join("hostile.jsonl");
        let mut all = vec![line.to_owned()];
        all.extend(strings(&doc["log_lines"]));
        write_log(&log, &all);
        let want = &doc["hostile_lines"][case];
        let rebuilt = rebuild_raw_stream(&log, dir.path().join("h.bin"));
        assert_eq!(name(rebuilt), want["rebuild"].as_str(), "{case}");
        let options = ReplayOptions {
            sleep: Box::new(|_| {}),
            ..ReplayOptions::default()
        };
        let replayed = replay_log(&log, &mut Vec::new(), options);
        assert_eq!(name(replayed), want["replay"].as_str(), "{case}");
    }
}
