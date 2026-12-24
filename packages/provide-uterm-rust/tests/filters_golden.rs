// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` filter corpus committed by the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io;

use provide_uterm::filters::*;
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/filters_golden.json"
);

fn replay(cases: &Value, consume: fn(&mut &[u8]) -> io::Result<()>) -> usize {
    let cases = cases.as_array().expect("case list");
    for case in cases {
        let stream = hex::decode(case["stream"].as_str().unwrap()).unwrap();
        let mut reader = stream.as_slice();
        consume(&mut reader).unwrap();
        assert_eq!(
            hex::encode(reader),
            case["remaining"].as_str().unwrap(),
            "{case}"
        );
        let consumed = (stream.len() - reader.len()) as u64;
        assert_eq!(consumed, case["consumed"].as_u64().unwrap(), "{case}");
    }
    cases.len()
}

#[test]
fn replays_python_corpus() {
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap();
    for (name, value) in [
        ("IAC", IAC),
        ("WILL", WILL),
        ("WONT", WONT),
        ("DO", DO),
        ("DONT", DONT),
        ("SB", SB),
        ("SE", SE),
        ("ESC", ESC),
    ] {
        assert_eq!(
            doc["constants"][name].as_u64(),
            Some(u64::from(value)),
            "{name}"
        );
    }
    assert_eq!(replay(&doc["iac"], |r| consume_iac(r)), 14);
    assert_eq!(replay(&doc["escape"], |r| consume_escape(r)), 12);
}
