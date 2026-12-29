// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` corpora recorded for the `TypeScript` port.

#![cfg(test)]

use provide_uterm::pycompat::{dumps, float_repr, json_float, loads, round_to, DumpsOptions};
use serde_json::Value;

const TESTDATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata/");

fn corpus(name: &str) -> Value {
    loads(&std::fs::read_to_string(format!("{TESTDATA}{name}")).unwrap()).unwrap()
}

#[test]
fn json_dumps_corpus() {
    let corpus = corpus("pyjson_golden.json");
    let portable = corpus["portable"].as_array().unwrap();
    assert_eq!(portable.len(), 38);
    let unicode = DumpsOptions {
        ensure_ascii: false,
        ..DumpsOptions::CANONICAL
    };
    for case in portable {
        let value = &case["value"];
        assert_eq!(
            dumps(value, &DumpsOptions::CANONICAL),
            case["canonical"].as_str().unwrap()
        );
        assert_eq!(
            dumps(value, &DumpsOptions::COMPACT),
            case["unsorted"].as_str().unwrap()
        );
        assert_eq!(dumps(value, &unicode), case["unicode"].as_str().unwrap());
    }
}

/// The int/float split the `TypeScript` port cannot represent is exact here.
#[test]
fn json_float_corpus() {
    let corpus = corpus("pyjson_golden.json");
    let cases = corpus["float_divergences"].as_array().unwrap();
    assert_eq!(cases.len(), 9);
    for case in cases {
        let canonical = case["canonical"].as_str().unwrap();
        assert_eq!(
            dumps(&loads(canonical).unwrap(), &DumpsOptions::CANONICAL),
            canonical
        );
        if let Ok(value) = canonical.parse::<f64>() {
            assert_eq!(json_float(value), canonical);
            assert_eq!(float_repr(value), case["repr"].as_str().unwrap());
        }
    }
}

#[test]
fn round_to_corpus() {
    let corpus = corpus("pyround_golden.json");
    let cases = corpus["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 38);
    for case in cases {
        // json.dumps writes repr(), which round-trips, so the decimal fields
        // carry the same bits as the hex ones.
        let value = case["value"].as_f64().unwrap();
        let ndigits = usize::try_from(case["ndigits"].as_u64().unwrap()).unwrap();
        let want = case["rounded"].as_f64().unwrap();
        assert_eq!(
            round_to(value, ndigits).to_bits(),
            want.to_bits(),
            "{}: round({value:?}, {ndigits})",
            case["name"]
        );
    }
    assert!(round_to(f64::NAN, 2).is_nan());
}
