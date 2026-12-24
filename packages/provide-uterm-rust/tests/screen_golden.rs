// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` corpus `screen_golden.json` and the `screen` sections
//! of the Go conformance vectors.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use base64::Engine as _;
use provide_uterm::screen::*;
use serde_json::{json, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/screen_golden.json"
);
const VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/conformance/testdata/vectors.json"
);

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect(path)).expect(path)
}

fn text(v: &Value) -> &str {
    v.as_str().expect("string")
}

fn records<'a>(doc: &'a Value, section: &str) -> &'a [Value] {
    let records = doc[section].as_array().expect(section);
    assert!(!records.is_empty(), "{section} is empty");
    records
}

#[test]
fn cp437_records() {
    let g = load(GOLDEN);
    let all: Vec<u8> = (0..=255).collect();
    let table: Vec<u32> = decode_cp437(&all).chars().map(u32::from).collect();
    assert_eq!(g["cp437_table"], json!(table));
    for r in records(&g, "cp437_encode") {
        let got = hex::encode(encode_cp437(text(&r["text"])));
        assert_eq!(r["bytes"], got, "{r}");
    }
}

#[test]
fn text_records() {
    let g = load(GOLDEN);
    for r in records(&g, "normalize") {
        let got = normalize_terminal_text(text(&r["text"]));
        assert_eq!(r["out"], got, "{r}");
    }
    for r in records(&g, "action_tags") {
        let max = r["max_tags"].as_i64().expect("max_tags");
        let got = extract_action_tags(text(&r["text"]), max);
        assert_eq!(r["out"], json!(got), "{r}");
    }
    for r in records(&g, "clean_screen") {
        let max = r["max_lines"].as_i64().expect("max_lines");
        let got = clean_screen_for_display(text(&r["screen"]), max);
        assert_eq!(r["out"], json!(got), "{r}");
    }
}

#[test]
fn extraction_records() {
    let g = load(GOLDEN);
    for r in records(&g, "menu_options") {
        let got: Vec<[String; 2]> = extract_menu_options(text(&r["screen"]), r["pattern"].as_str())
            .expect("within bounds")
            .into_iter()
            .map(|o| [o.key, o.description])
            .collect();
        assert_eq!(r["out"], json!(got), "{r}");
    }
    for r in records(&g, "numbered_list") {
        let got: Vec<[String; 2]> =
            extract_numbered_list(text(&r["screen"]), r["pattern"].as_str())
                .expect("within bounds")
                .into_iter()
                .map(|o| [o.number, o.description])
                .collect();
        assert_eq!(r["out"], json!(got), "{r}");
    }
    for r in records(&g, "key_values") {
        let patterns: Vec<(&str, &str)> = r["patterns"]
            .as_object()
            .expect("patterns")
            .iter()
            .map(|(k, v)| (k.as_str(), text(v)))
            .collect();
        let got = extract_key_value_pairs(text(&r["screen"]), &patterns).expect("within bounds");
        // serde_json keeps the recorded object's order, which is Python's.
        let want: Vec<(&str, &str)> = r["out"]
            .as_object()
            .expect("out")
            .iter()
            .map(|(k, v)| (k.as_str(), text(v)))
            .collect();
        let got: Vec<(&str, &str)> = got.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(got, want, "{r}");
    }
}

#[test]
fn conformance_vectors() {
    let v = load(VECTORS);
    for r in records(&v, "normalize_terminal_text") {
        assert_eq!(r["out"], normalize_terminal_text(text(&r["in"])), "{r}");
    }
    for r in records(&v, "cp437_roundtrip") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text(&r["bytes_b64"]))
            .expect("base64");
        let decoded = decode_cp437(&bytes);
        assert_eq!(r["decoded"], decoded, "{r}");
        assert_eq!(encode_cp437(&decoded), bytes, "{r}");
    }
}
