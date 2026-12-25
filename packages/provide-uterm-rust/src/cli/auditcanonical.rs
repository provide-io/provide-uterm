// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The canonical form an audit record is hashed over.
//!
//! `json.dumps(fields, sort_keys=True, separators=(",", ":"),
//! ensure_ascii=False)` over every field but the record's own hash. A writer
//! and a verifier must agree on it byte for byte.

use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use super::auditchain::RECORD_KEYS;
use crate::pycompat::{dumps_map, DumpsOptions};

/// The record field that is not hashed: it holds the hash.
pub(super) const HASH_KEY: &str = "record_hash";

const CANONICAL: DumpsOptions = DumpsOptions {
    ensure_ascii: false,
    ..DumpsOptions::CANONICAL
};

/// The bytes `record`'s hash is computed over: its [`RECORD_KEYS`] but the
/// hash itself, as canonical JSON. Numbers keep the form they were written in
/// as Python reads them, so an integer of any size is exact.
#[must_use]
pub fn canonical_payload(record: &Map<String, Value>) -> Vec<u8> {
    let fields: Map<String, Value> = RECORD_KEYS
        .iter()
        .filter(|key| **key != HASH_KEY)
        .filter_map(|key| Some(((*key).to_owned(), record.get(*key)?.clone())))
        .collect();
    dumps_map(&fields, &CANONICAL).into_bytes()
}

/// The lowercase hex SHA-256 of a canonical payload.
#[must_use]
pub fn compute_record_hash(payload: &[u8]) -> String {
    hex::encode(Sha256::digest(payload))
}

#[cfg(test)]
mod tests {
    use super::{canonical_payload, compute_record_hash};
    use serde_json::{json, Map, Value};

    fn canonical(detail: &Value) -> String {
        let record: Map<String, Value> = Map::from_iter([
            ("detail".to_owned(), detail.clone()),
            ("z".to_owned(), json!(1)),
        ]);
        String::from_utf8(canonical_payload(&record)).expect("utf-8")
    }

    fn parsed(text: &str) -> String {
        canonical(&serde_json::from_str(text).expect("json"))
    }

    /// Go `auditcanonical_test.go`: every expectation is what `CPython` writes.
    #[test]
    fn values_are_written_as_python_writes_them() {
        for (written, want) in [
            ("null", "null"),
            ("true", "true"),
            ("[]", "[]"),
            ("{}", "{}"),
            ("[1, [2], {}]", "[1,[2],{}]"),
            (
                r#"{"b": 1, "a": {"d": 2, "c": 3}}"#,
                r#"{"a":{"c":3,"d":2},"b":1}"#,
            ),
            (r#""é ☃ 😀""#, r#""é ☃ 😀""#),
            (
                r#""\u0001\b\f\n\r\t\"\\/\u007f""#,
                "\"\\u0001\\b\\f\\n\\r\\t\\\"\\\\/\u{7f}\"",
            ),
            ("1.0", "1.0"),
            ("1", "1"),
            ("-0", "0"),
            ("-0.0", "-0.0"),
            ("1700000000.0", "1700000000.0"),
            ("0.1", "0.1"),
            ("1e16", "1e+16"),
            ("1e15", "1000000000000000.0"),
            ("0.0001", "0.0001"),
            ("0.00001", "1e-05"),
            ("1E400", "Infinity"),
            (
                "123456789012345678901234567890",
                "123456789012345678901234567890",
            ),
        ] {
            assert_eq!(
                parsed(written),
                format!(r#"{{"detail":{want}}}"#),
                "{written}"
            );
        }
    }

    #[test]
    fn only_the_hashed_fields_are_taken() {
        let record = json!({"record_hash": "x", "seq": 1, "other": 2});
        let record = record.as_object().expect("object");
        assert_eq!(canonical_payload(record), br#"{"seq":1}"#);
        assert_eq!(
            compute_record_hash(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" // pragma: allowlist secret
        );
    }
}
