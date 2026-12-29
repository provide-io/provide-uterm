// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the record files captured from the Python server.

#![cfg(test)]

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use provide_uterm::capturestate::{CaptureRecord, RecordError, RecordKind};
use serde_json::Value;

fn golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-go/capturestate/testdata/capture_record_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn parse(golden: &Value, data: &[u8], kind: &str) -> Result<CaptureRecord, RecordError> {
    let kind = match kind {
        "live" => RecordKind::Live,
        "previous" => RecordKind::Previous,
        other => panic!("{other}"),
    };
    CaptureRecord::parse(data, golden["session_id"].as_str().unwrap(), kind)
}

fn encoded(record: &CaptureRecord) -> Value {
    serde_json::from_slice(&record.encode().unwrap()).unwrap()
}

#[test]
fn records_read_back_and_write_the_same_file() {
    let golden = golden();
    for kind in ["live", "previous"] {
        let file = golden["records"][kind].to_string();
        let record = parse(&golden, file.as_bytes(), kind).unwrap();
        assert_eq!(record.definition.owner.as_deref(), Some("blackbetty:7"));
        assert_eq!(
            record.screen.as_deref(),
            Some("\x1b[1mdeck\x1b[0m\nline two")
        );
        assert_eq!((record.cols, record.rows), (80, 24));
        assert_eq!(record.ended_at.is_some(), kind == "previous");
        // Byte for byte, but for the escapes Python writes.
        assert_eq!(encoded(&record).to_string(), file);
    }
}

#[test]
fn refusals_are_in_the_same_words() {
    let golden = golden();
    let cases = golden["refusals"].as_array().unwrap();
    assert_eq!(cases.len(), 56);
    for case in cases {
        let kind = case["kind"].as_str().unwrap();
        let error = parse(&golden, case["data"].to_string().as_bytes(), kind).unwrap_err();
        assert_eq!(case["error"], error.to_string(), "{}", case["name"]);
    }
    for case in golden["bad_files"].as_array().unwrap() {
        let content = STANDARD
            .decode(case["content_b64"].as_str().unwrap())
            .unwrap();
        let error = parse(&golden, &content, "live").unwrap_err();
        assert_eq!(case["error"], error.to_string(), "{}", case["name"]);
    }
}

#[test]
fn files_of_other_builds_are_read() {
    let golden = golden();
    let cases = golden["accepted"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let record = parse(&golden, case["data"].to_string().as_bytes(), "live").unwrap();
        assert_eq!(
            encoded(&record)["session"],
            case["session"],
            "{}",
            case["name"]
        );
        let ignored = serde_json::to_value(&record.ignored_keys).unwrap();
        assert_eq!(ignored, case["ignored_keys"], "{}", case["name"]);
    }
}
