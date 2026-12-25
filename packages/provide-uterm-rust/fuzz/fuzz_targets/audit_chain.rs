// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Lines of an audit log. A chain that verifies stops doing so when any of
//! its records is altered or left out.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::audit::{parse_record, verify_records, ExpectedHead};
use serde_json::Value;

fuzz_target!(|text: &str| {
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
