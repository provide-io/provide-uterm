// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The audit chain verifier at its limits.

#![cfg(test)]

use std::io::Write as _;

use provide_uterm::audit::{
    compute_record_hash, parse_record, verify_audit_log, ChainVerifier, GENESIS_HASH,
};
use serde_json::json;

/// A record of the reference with 17 MiB of text, which is made as `CPython`
/// writes it: `json.dumps(record, separators=(",", ":"), ensure_ascii=False)`.
#[test]
fn a_record_of_any_length_is_read() {
    let text = "x".repeat(17 << 20);
    // The keys sorted, without the hash.
    let hashed = format!(
        r#"{{"action":"a","detail":{{"text":"{text}"}},"mono_ns":1,"prev_hash":"{GENESIS_HASH}","principal":"p","seq":1,"session_id":"s","session_tenant_id":null,"source_ip":"","tenant_id":null,"ts":1.5}}"#
    );
    let hash = compute_record_hash(hashed.as_bytes());
    let mut log = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        log,
        r#"{{"seq":1,"ts":1.5,"mono_ns":1,"action":"a","principal":"p","tenant_id":null,"session_id":"s","session_tenant_id":null,"source_ip":"","detail":{{"text":"{text}"}},"prev_hash":"{GENESIS_HASH}","record_hash":"{hash}"}}"#
    )
    .unwrap();
    let result = verify_audit_log(log.path(), None).unwrap();
    assert_eq!((result.ok, result.count, result.reason), (true, 1, None));
    assert_eq!(result.head_hash, Some(hash));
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
    assert_eq!(parse_record(twice), None);
    let once = r#"{"x\\":1,"y":2}"#;
    assert_eq!(parse_record(once), Some(json!({"x\\": 1, "y": 2})));
}

/// A number no JSON number stands for is one wherever it is.
#[test]
fn an_infinite_number_is_found_at_any_depth() {
    for text in [
        r#"{"a":1e999}"#,
        r#"{"a":[1e999]}"#,
        r#"{"a":[[0,{"b":-1e999}]]}"#,
    ] {
        assert_eq!(parse_record(text), None, "{text}");
    }
    let finite = parse_record(r#"{"a":[1e30]}"#);
    assert_eq!(finite, Some(json!({"a": [1e30]})));
}
