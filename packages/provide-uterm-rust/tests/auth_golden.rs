// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` auth corpus committed by the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use provide_uterm::auth::fingerprint_from_openssh_blob;
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/auth_golden.json"
);

fn load() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().expect("array")
}

fn text(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn bytes(value: &Value) -> Vec<u8> {
    list(value)
        .iter()
        .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
        .collect()
}

/// The reference's message, without the decoder's own wording.
fn kind(message: &str) -> &str {
    message.split(':').next().unwrap()
}

#[test]
fn blobs() {
    let doc = load();
    let (blobs, bad_blobs) = (list(&doc["blobs"]), list(&doc["bad_blobs"]));
    assert_eq!((blobs.len(), bad_blobs.len()), (22, 3));
    for case in blobs {
        let got = fingerprint_from_openssh_blob(&bytes(&case["blob"])).unwrap();
        assert_eq!(got, text(&case["fingerprint"]), "{case}");
        assert!(got.starts_with(text(&doc["fingerprint_prefix"])));
    }
    for case in bad_blobs {
        let err = fingerprint_from_openssh_blob(&bytes(&case["blob"])).unwrap_err();
        assert_eq!(kind(&err.to_string()), kind(text(&case["error"])), "{case}");
    }
}
