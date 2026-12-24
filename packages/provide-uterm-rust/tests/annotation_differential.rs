// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the Go port's `CPython` differential golden in place.

// Golden helpers sit outside `#[test]` fns, and a broken corpus must fail loudly.
#![allow(clippy::expect_used)]

use provide_uterm::annotation::{
    mask_secrets, Annotation, PatternDetector, StreamingDetector, SECRET_MARKER,
    SECRET_MASK_PATTERNS,
};
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/annotation/testdata/differential_golden.json"
);

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).expect("read golden")).expect("parse")
}

fn cases<'a>(value: &'a Value, what: &str) -> &'a Vec<Value> {
    let list = value.as_array().expect("array");
    assert!(!list.is_empty(), "no {what} in golden");
    list
}

fn text(v: &Value) -> &str {
    v.as_str().expect("string")
}

fn int(v: &Value) -> i64 {
    v.as_i64().expect("int")
}

fn dicts(anns: &[Annotation]) -> Value {
    anns.iter().map(|a| Value::Object(a.to_dict())).collect()
}

#[test]
fn differential_detect() {
    let golden = golden();
    let detector = PatternDetector::default();
    let all = cases(&golden["detect_cases"], "detect cases");
    for case in all {
        let input = text(&case["text"]);
        let (anns, max_end) = detector
            .scan(text(&case["event_type"]), input, int(&case["seq"]))
            .expect("scan");
        let max_end = i64::try_from(max_end).expect("fits");
        assert_eq!(max_end, int(&case["max_end"]), "max_end for {input:?}");
        assert_eq!(
            dicts(&anns),
            case["annotations"],
            "annotations for {input:?}"
        );
    }
}

#[test]
fn differential_streaming() {
    let golden = golden();
    let all = cases(&golden["stream_cases"], "stream cases");
    for (ci, case) in all.iter().enumerate() {
        let max_carry = usize::try_from(int(&case["max_carry"])).expect("carry");
        let mut stream =
            StreamingDetector::new(PatternDetector::default(), max_carry).expect("stream");
        for (i, chunk) in cases(&case["chunks"], "chunks").iter().enumerate() {
            let out = stream
                .detect(
                    text(&chunk["event_type"]),
                    text(&chunk["text"]),
                    int(&chunk["seq"]),
                )
                .expect("detect");
            assert_eq!(
                dicts(&out),
                case["outputs"][i],
                "stream case {ci} chunk {i}"
            );
        }
    }
}

#[test]
fn differential_masks() {
    let golden = golden();
    let masks = &golden["masks"];
    assert_eq!(text(&masks["marker"]), SECRET_MARKER);
    let patterns: Vec<&str> = cases(&masks["patterns"], "patterns")
        .iter()
        .map(text)
        .collect();
    assert_eq!(patterns, SECRET_MASK_PATTERNS);
    let all = cases(&masks["cases"], "mask cases");
    for case in all {
        let input = text(&case["text"]);
        assert_eq!(mask_secrets(input), text(&case["masked"]), "{input:?}");
    }
}
