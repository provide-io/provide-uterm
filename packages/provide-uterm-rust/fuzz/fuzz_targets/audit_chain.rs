// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Lines of an audit log. A chain that verifies stops doing so when any of
//! its records is altered or left out, and what is read has one meaning and a
//! bounded depth, however deep the line nests.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::audit::{parse_record, verify_records, ExpectedHead, MAX_RECORD_DEPTH};
use serde_json::Value;

/// The levels of `value`, itself the first.
fn depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Value::Object(fields) => 1 + fields.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// `line` as the detail of a record that nests a further `levels`.
fn buried(line: &str, levels: usize) -> String {
    let (open, close) = ("[".repeat(levels), "]".repeat(levels));
    format!(r#"{{"detail":{open}{line}{close}}}"#)
}

fuzz_target!(|text: &str| {
    let levels = text.len() % (2 * MAX_RECORD_DEPTH);
    if let Some(record) = parse_record(&buried(text, levels)) {
        assert!(depth(&record) <= MAX_RECORD_DEPTH);
        assert!(levels < MAX_RECORD_DEPTH);
    }
    let records: Vec<Value> = text.lines().filter_map(parse_record).collect();
    let result = verify_records(&records, None);
    assert_eq!(result.ok, result.reason.is_none());
    let (true, Some(seq), Some(hash)) = (result.ok, result.head_seq, result.head_hash) else {
        return;
    };
    let head = ExpectedHead { seq, hash };
    assert!(verify_records(&records, Some(&head)).ok);
    assert!(!verify_records(&records[..records.len() - 1], Some(&head)).ok);
    let mut altered = records;
    altered[0]["action"] = Value::from(format!("{}x", altered[0]["action"]));
    assert!(!verify_records(&altered, Some(&head)).ok);
});
