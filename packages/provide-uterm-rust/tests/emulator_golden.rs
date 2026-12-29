// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the Python-recorded emulator corpora, in place, and resumes from
//! snapshots taken between any two tokens of a stream.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use provide_uterm::emulator::{
    EmulatorOptions, Encoding, TerminalEmulator, DEFAULT_COLS, DEFAULT_ROWS, DEFAULT_TERM,
};
use provide_uterm::screen::encode_cp437;
use regex::bytes::Regex;
use serde_json::{json, Value};

fn read(path: &str) -> Vec<u8> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    fs::read(format!("{root}/{path}")).unwrap()
}

fn corpus(path: &str) -> Value {
    serde_json::from_slice(&read(path)).unwrap()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}

fn base64(value: &Value) -> Vec<u8> {
    BASE64_STANDARD.decode(value.as_str().unwrap()).unwrap()
}

fn sized(cols: u32, rows: u32, encoding: Encoding) -> TerminalEmulator {
    let options = EmulatorOptions {
        cols,
        rows,
        encoding,
        ..EmulatorOptions::default()
    };
    TerminalEmulator::new(options).unwrap()
}

/// An emulator of a record's size and encoding, fed `reads`.
fn fed(record: &Value, encoding: Encoding, reads: &[Vec<u8>]) -> TerminalEmulator {
    let size = |key: &str| u32::try_from(record[key].as_u64().unwrap()).unwrap();
    let mut emulator = sized(size("cols"), size("rows"), encoding);
    for data in reads {
        emulator.process(data);
    }
    emulator
}

/// Compares the snapshot with every field `want` has.
fn assert_snapshot(emulator: &mut TerminalEmulator, want: &Value, name: &str) {
    let snapshot = serde_json::to_value(emulator.get_snapshot()).unwrap();
    for (field, want) in want.as_object().unwrap() {
        assert_eq!(&snapshot[field], want, "{name}: {field}");
    }
}

#[test]
fn go_corpus() {
    let cases = corpus("packages/provide-uterm-go/emulator/testdata/python_golden.json");
    let cases = cases.as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for (i, case) in cases.iter().enumerate() {
        let raw = hex::decode(text(case, "raw_hex")).unwrap();
        let mut e = sized(40, 6, Encoding::Cp437);
        e.process(&raw);
        let want = json!({
            "screen": case["screen"],
            "screen_hash": case["hash"],
            "cursor": case["cursor"],
            "cursor_at_end": case["cae"],
            "has_trailing_space": case["hts"],
            "raw_tail": case["raw_tail"],
        });
        assert_snapshot(&mut e, &want, &i.to_string());
        assert_eq!(e.ansi_screen().split('\n').next(), case["ansi0"].as_str());
    }
}

#[test]
fn typescript_corpus() {
    let golden = corpus("packages/provide-uterm-ts/testdata/emulator_golden.json");
    assert_eq!(
        golden["defaults"],
        json!({
            "cols": DEFAULT_COLS, "rows": DEFAULT_ROWS, "term": DEFAULT_TERM,
            "receive_encoding": Encoding::default().as_str(),
        })
    );
    let cases = list(&golden, "cases");
    assert_eq!(cases.len(), 27);
    for case in cases {
        let chunks = list(case, "chunks").iter();
        let chunks: Vec<Vec<u8>> = chunks.map(|c| encode_cp437(c.as_str().unwrap())).collect();
        let mut e = fed(case, Encoding::Cp437, &chunks);
        let name = text(case, "name");
        assert_snapshot(&mut e, &case["snapshot"], name);
        assert_eq!(e.ansi_screen(), text(case, "ansi_screen"), "{name}");
        assert_eq!(e.raw_tail(), text(case, "raw_tail"), "{name}");
    }

    let hello = || {
        let mut e = sized(20, 5, Encoding::Cp437);
        e.process(b"hello");
        e
    };
    let mut read_first = hello();
    read_first.get_snapshot();
    read_first.resize(10, 3).unwrap();
    assert_snapshot(
        &mut read_first,
        &golden["after_resize"]["snapshot"],
        "resize",
    );
    let mut never_read = hello();
    never_read.resize(10, 3).unwrap();
    let divergence = &golden["resize_order_divergence"];
    assert_eq!(
        read_first.get_snapshot().screen,
        text(divergence, "read_first")
    );
    assert_eq!(
        never_read.get_snapshot().screen,
        text(divergence, "never_read")
    );
    let mut reset = hello();
    reset.reset();
    assert_snapshot(&mut reset, &golden["after_reset"]["snapshot"], "reset");
}

#[test]
fn conformance_vector() {
    let vectors = corpus("packages/provide-uterm-go/conformance/testdata/vectors.json");
    let mut want = vectors["emulator_snapshot"].clone();
    let feed = base64(&want.as_object_mut().unwrap().remove("feed_b64").unwrap());
    let mut e = fed(&want, Encoding::Cp437, &[feed]);
    assert_snapshot(&mut e, &want, "vector");
}

#[test]
fn fuzz_corpus() {
    let corpus = corpus("conformance/fuzz/ansi_emulator_fuzz.json");
    let families = ["emulator", "hostile", "regressions"].map(|name| list(&corpus, name));
    assert_eq!(families.map(<[Value]>::len), [128, 41, 3]);
    for case in families.into_iter().flatten() {
        // The families that name no encoding were recorded with the default.
        let encoding = case["receive_encoding"]
            .as_str()
            .map_or_else(Encoding::default, |name| name.parse().unwrap());
        let chunks: Vec<Vec<u8>> = list(case, "chunks_b64").iter().map(base64).collect();
        let whole = vec![chunks.concat()];
        for (kind, reads) in [("chunked", &chunks), ("single", &whole)] {
            let name = format!("{} {kind}", case["id"]);
            let mut want = case[kind].clone();
            let mut e = fed(&want, encoding, reads);
            let fields = want.as_object_mut().unwrap();
            let ansi = base64(&fields.remove("ansi_screen_b64").unwrap());
            let screen = base64(&fields.remove("screen_b64").unwrap());
            fields.insert("screen".into(), String::from_utf8(screen).unwrap().into());
            assert_snapshot(&mut e, &want, &name);
            assert_eq!(e.ansi_screen(), String::from_utf8(ansi).unwrap(), "{name}");
        }
    }
}

#[test]
fn session_encoding_corpus() {
    let corpus = corpus("conformance/snapshot/session_encoding.json");
    let records = list(&corpus, "records");
    assert!(records.len() >= 10, "{} records", records.len());
    let mut encodings = BTreeSet::new();
    for record in records {
        let name = text(record, "name");
        encodings.insert(text(record, "encoding"));
        let reads: Vec<Vec<u8>> = list(record, "reads").iter().map(base64).collect();
        let mut e = fed(record, text(record, "encoding").parse().unwrap(), &reads);
        let want = json!({"screen": record["screen"], "cursor": record["cursor"]});
        assert_snapshot(&mut e, &want, name);
        assert_eq!(e.ansi_screen(), text(record, "ansi_screen"), "{name}");
    }
    assert_eq!(encodings.len(), 2);
}

/// The places between terminal tokens: a viewer handed half an escape sequence
/// would print the other half, whatever the snapshot said.
fn splits(data: &[u8]) -> Vec<usize> {
    let token = r"(?s-u)\x1b\[[0-?]*[ -/]*[@-~]|\x1b[()][0-9A-Za-z]|\x1b.|.";
    let token = Regex::new(token).unwrap();
    let ends = token.find_iter(data).map(|found| found.end());
    std::iter::once(0).chain(ends).collect()
}

/// Checks that a viewer painted from a snapshot taken at each of `splits` and
/// fed the rest ends where one fed the whole stream does.
fn assert_resumes(data: &[u8], splits: &[usize], cols: u32, rows: u32) {
    let state = |mut e: TerminalEmulator| {
        (
            e.get_snapshot().screen,
            e.get_snapshot().cursor,
            e.ansi_screen(),
        )
    };
    let new = || sized(cols, rows, Encoding::Cp437);
    let mut whole = new();
    whole.process(data);
    let want = state(whole);
    let mut live = new();
    let mut fed = 0;
    for &split in splits {
        live.process(&data[fed..split]);
        fed = split;
        let mut viewer = new();
        viewer.process(&encode_cp437(&live.ansi_screen().replace('\n', "\r\n")));
        viewer.process(&data[split..]);
        assert_eq!(state(viewer), want, "split at byte {split}");
    }
}

#[test]
fn relative_painting_resumes_anywhere() {
    let data = read("conformance/snapshot/relative_paint_80x24.bin");
    assert_eq!(data.len(), 4634);
    let splits = splits(&data);
    assert!(splits.len() > 1500, "only {} split points", splits.len());
    assert_resumes(&data, &splits, 80, 24);
}

#[test]
fn state_resumes_anywhere() {
    let deferred = format!("\x1b[2;1H{}\x1b[32mY\x1b[35mwrapped", "x".repeat(19));
    let origin = format!("\x1b[2;4r\x1b[?6h\x1b[2;1H{}next", "z".repeat(20));
    let no_wrap = format!("\x1b[?7l{}bc", "a".repeat(20));
    for (rows, stream) in [
        (5, "top\r\n\x1b[2Bmid\x1b[3D\x1b[1Aup"),
        (5, "\x1b[44;1;37m\x1b[5C\x1b[1Bboard"),
        (5, "\x1b[3mit\x1b[23;9mst\x1b[m plain\x1b[3m!"),
        (
            8,
            "line1\r\n\x1b[2;5r\x1b[3Bin\r\n\r\n\r\nscrolled\r\nagain",
        ),
        (
            8,
            "line1\r\n\x1b[2;5r\x1b[?6h\x1b[3Bin\r\n\r\n\r\nscrolled\r\nagain",
        ),
        (4, &deferred),
        (6, &origin),
        (3, &no_wrap),
        (3, "abcdef\r\x1b[4hXY"),
        (3, "\x1b[20h\x1b[5Cab\ncd"),
    ] {
        let data = stream.as_bytes();
        assert_resumes(data, &splits(data), 20, rows);
    }
}
