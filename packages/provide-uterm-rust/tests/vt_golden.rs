// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the two pyte-recorded corpora the Go port tests against, in place.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;

use provide_uterm::vt::{Char, Screen, Stream};
use serde_json::{json, Map, Value};

const TESTDATA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/vt/testdata/"
);

fn read(name: &str) -> String {
    fs::read_to_string(format!("{TESTDATA}{name}")).unwrap()
}

fn int(value: &Value) -> i64 {
    value.as_i64().unwrap()
}

/// Screen state in the shape the differential harness dumps: display, cursor,
/// non-default rendered cells, title, icon name, modes, margins and tab stops.
fn snapshot_state(s: &mut Screen) -> Value {
    let mut cells = Map::new();
    for y in 0..s.lines() {
        for x in 0..s.columns() {
            let c = s.at(y, x);
            if c != Char::default() {
                let flags = [
                    c.bold,
                    c.italics,
                    c.underscore,
                    c.strikethrough,
                    c.reverse,
                    c.blink,
                ];
                let mut cell = vec![json!(c.data), json!(c.fg), json!(c.bg)];
                cell.extend(flags.map(Value::Bool));
                cells.insert(format!("{y},{x}"), Value::Array(cell));
            }
        }
    }
    let display = s.display();
    let cursor = s.cursor();
    json!({
        "display": display,
        "cursor": {"x": cursor.x, "y": cursor.y, "hidden": cursor.hidden},
        "cells": cells,
        "title": s.title(),
        "icon_name": s.icon_name(),
        "mode": s.modes(),
        "margins": s.margins().map(|m| [m.top, m.bottom]),
        "tabstops": s.tab_stops(),
    })
}

/// `golden.jsonl`: full-state comparison of every case.
#[test]
fn golden_corpus() {
    let corpus = read("golden.jsonl");
    let mut mismatches = Vec::new();
    let mut total = 0;
    for line in corpus.lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        total += 1;
        let mut screen = Screen::new(int(&case["cols"]), int(&case["rows"]));
        let mut stream = Stream::new();
        if let Some(use_utf8) = case["use_utf8"].as_bool() {
            stream.use_utf8 = use_utf8;
        }
        for step in case["steps"].as_array().unwrap() {
            if let Some(data) = step["feed"].as_str() {
                stream.feed(&mut screen, data);
            } else {
                screen.resize(int(&step["resize"][0]), int(&step["resize"][1]));
            }
        }
        let (got, want) = (snapshot_state(&mut screen), &case["expected"]);
        if got != *want {
            mismatches.push(format!("{}\n got: {got}\nwant: {want}", case["id"]));
        }
    }
    println!("golden.jsonl: {total} cases replayed");
    assert!(total >= 100, "suspiciously small corpus: {total} cases");
    assert!(
        mismatches.is_empty(),
        "{} of {total} cases differ:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

/// A cell of a `vt_golden.json` record.
fn corpus_cell(c: &Value) -> Char {
    let text = |key: &str| c[key].as_str().unwrap().to_owned();
    let flag = |key: &str| c[key].as_bool().unwrap();
    Char {
        data: text("data"),
        fg: text("fg").into(),
        bg: text("bg").into(),
        bold: flag("bold"),
        dim: false,
        concealed: false,
        italics: flag("italics"),
        underscore: flag("underscore"),
        strikethrough: flag("strikethrough"),
        reverse: flag("reverse"),
        blink: flag("blink"),
    }
}

/// Feeds a record to a fresh screen and compares display, cursor and every
/// cell with what pyte left.
fn replay_record(record: &Value, use_utf8: bool) {
    let name = &record["name"];
    // The divergence records are 20x6 and keep their state under "pyte".
    let (columns, lines, want) = match record.get("state") {
        Some(state) => (int(&record["cols"]), int(&record["rows"]), state),
        None => (20, 6, &record["pyte"]),
    };
    let mut s = Screen::new(columns, lines);
    let mut st = Stream::new();
    st.use_utf8 = use_utf8;
    for chunk in record["chunks"].as_array().unwrap() {
        st.feed(&mut s, chunk.as_str().unwrap());
    }

    assert_eq!(json!(s.display()), want["display"], "{name}: display");
    let cursor = s.cursor();
    let cursor = json!({"x": cursor.x, "y": cursor.y, "hidden": cursor.hidden});
    assert_eq!(cursor, want["cursor"], "{name}: cursor");
    let cells: BTreeMap<(i64, i64), Char> = want["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| ((int(&c["y"]), int(&c["x"])), corpus_cell(c)))
        .collect();
    for y in 0..lines {
        for x in 0..columns {
            let want = cells.get(&(y, x)).cloned().unwrap_or_default();
            assert_eq!(s.at(y, x), want, "{name}: cell {y},{x}");
        }
    }
}

/// `vt_golden.json`: the corpus shared with the TypeScript and C# ports.
#[test]
fn shared_corpus() {
    let corpus: Value = serde_json::from_str(&read("vt_golden.json")).unwrap();
    let mut total = 0;
    for (section, use_utf8) in [
        ("cases", true),
        ("dec_graphics_cases", false),
        ("stall_divergences", true),
        ("reference_fix_cases", true),
    ] {
        let records = corpus[section].as_array().unwrap();
        for record in records {
            replay_record(record, use_utf8);
        }
        println!("{section}: {} records replayed", records.len());
        total += records.len();
    }
    assert!(total >= 200, "only {total} records replayed");
}
