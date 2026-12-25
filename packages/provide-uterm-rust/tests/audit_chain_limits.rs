// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The audit chain verifier at its limits.

#![cfg(test)]

use std::io::Write as _;

use provide_uterm::audit::{parse_record, verify_audit_log, ChainVerifier, MAX_AUDIT_LINE_BYTES};
use serde_json::{json, Value};

#[test]
fn the_longest_line_is_read_and_a_longer_one_is_not() {
    assert_eq!(MAX_AUDIT_LINE_BYTES, 16_777_216);
    let mut log = tempfile::NamedTempFile::new().unwrap();
    // A blank line, which does not count, as long as a line may be.
    log.write_all(&vec![b' '; MAX_AUDIT_LINE_BYTES]).unwrap();
    let result = verify_audit_log(log.path(), None).unwrap();
    assert_eq!((result.ok, result.reason), (true, None));
    log.write_all(b" ").unwrap();
    let result = verify_audit_log(log.path(), None).unwrap();
    assert_eq!(result.reason.as_deref(), Some("unparseable line 1"));
}

#[test]
fn every_record_seen_is_counted_the_bad_ones_too() {
    let mut verifier = ChainVerifier::default();
    assert_eq!(verifier.count(), 0);
    for seen in 1..=3 {
        verifier.push(&json!("not a record"));
        assert_eq!(verifier.count(), seen);
    }
    // The verdict stays where the chain broke.
    assert_eq!(verifier.finish(None).count, 1);
}

/// Only a log that does not exist is a verdict. One that may well exist but
/// cannot be opened must not read as "there is none".
#[test]
fn a_log_that_cannot_be_opened_is_an_error() {
    let file = tempfile::NamedTempFile::new().unwrap();
    assert!(verify_audit_log(&file.path().join("log"), None).is_err());
    let missing = verify_audit_log(&file.path().with_extension("none"), None).unwrap();
    assert_eq!(missing.reason.as_deref(), Some("audit log not found"));
}

/// An escaped quote does not end a name, so it cannot hide that one repeats.
#[test]
fn a_repeated_name_is_found_behind_an_escaped_quote() {
    let twice = r#"{"x\"y":1,"x\"y":2}"#;
    assert_eq!(parse_record(twice), Some(Value::Null));
    let once = r#"{"x\\":1,"y":2}"#;
    assert_eq!(parse_record(once), Some(json!({"x\\": 1, "y": 2})));
}
