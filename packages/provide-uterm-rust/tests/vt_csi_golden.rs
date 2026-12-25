// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays what the reference makes of the inside of a CSI sequence: every
//! short combination of the characters that can stand there.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use provide_uterm::vt::{Screen, Stream};
use serde_json::{json, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/vt_csi_golden.json"
);

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

/// Display, cursor column and row, hidden, and underlined cells after `chunks`,
/// as `gen_vt_csi_golden.py` records them.
fn state<'a>(golden: &Value, chunks: impl IntoIterator<Item = &'a str>) -> Value {
    let size = |key: &str| golden[key].as_i64().unwrap();
    let mut screen = Screen::new(size("cols"), size("rows"));
    let mut stream = Stream::new();
    for chunk in chunks {
        stream.feed(&mut screen, chunk);
    }
    let underlined: Vec<[i64; 2]> = (0..screen.lines())
        .flat_map(|y| (0..screen.columns()).map(move |x| [y, x]))
        .filter(|&[y, x]| screen.at(y, x).underscore)
        .collect();
    let rows: Vec<String> = screen.display();
    let rows: Vec<&str> = rows.iter().map(|row| row.trim_end()).collect();
    let cursor = screen.cursor();
    json!([
        rows.join("|"),
        cursor.x,
        cursor.y,
        cursor.hidden,
        underlined
    ])
}

/// Feeds `input` between the corpus's two texts, whole and by character.
fn check(golden: &Value, input: &str, want: &Value) -> Option<String> {
    let whole = state(golden, ["ab\ncd", input, "XYZ"]);
    // CAN and SUB, once drawn, stop the run of text they are in, and a run
    // ends with its feed.
    let split = if input.contains(['\x18', '\x1a']) {
        whole.clone()
    } else {
        let mut chunks = vec!["ab\ncd"];
        chunks.extend(input.split_inclusive(|_| true));
        chunks.push("XYZ");
        state(golden, chunks)
    };
    (whole != *want || split != *want)
        .then(|| format!("{input:?}: {whole} / {split}, reference {want}"))
}

fn mismatches(golden: &Value, family: &str, introducer: &str) -> (usize, Vec<String>) {
    let records = golden[family].as_array().unwrap();
    let wrong = records.iter().filter_map(|record| {
        let input = format!("{introducer}{}", record[0].as_str().unwrap());
        check(golden, &input, &record[1])
    });
    (records.len(), wrong.collect())
}

#[test]
fn csi_records() {
    let (count, wrong) = mismatches(&golden(), "records", "\x1b[");
    assert!(count >= 1520, "{count} records");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn escapes_that_take_one_more_character() {
    let (count, wrong) = mismatches(&golden(), "escapes", "");
    assert_eq!(count, 9);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
