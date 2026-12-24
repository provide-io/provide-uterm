// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` auth corpus committed by the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use provide_uterm::auth::{
    fingerprint_from_openssh_blob, parse_authorized_keys_line, AuthorizedKeysFileResolver,
    NullResolver, ResolvedIdentity, SshKeyResolver,
};
use serde_json::{json, Value};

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
fn blobs_and_lines() {
    let doc = load();
    let (blobs, bad_blobs) = (list(&doc["blobs"]), list(&doc["bad_blobs"]));
    assert_eq!((blobs.len(), bad_blobs.len()), (10, 3));
    for case in blobs {
        let got = fingerprint_from_openssh_blob(&bytes(&case["blob"])).unwrap();
        assert_eq!(got, text(&case["fingerprint"]), "{case}");
        assert!(got.starts_with(text(&doc["fingerprint_prefix"])));
    }
    for case in bad_blobs {
        let err = fingerprint_from_openssh_blob(&bytes(&case["blob"])).unwrap_err();
        assert_eq!(kind(&err.to_string()), kind(text(&case["error"])), "{case}");
    }
    let (lines, bad_lines) = (list(&doc["lines"]), list(&doc["bad_lines"]));
    assert_eq!((lines.len(), bad_lines.len()), (17, 4));
    for case in lines {
        let entry = parse_authorized_keys_line(text(&case["line"])).unwrap();
        assert_eq!(entry.subject, text(&case["subject"]), "{case}");
        assert_eq!(entry.fingerprint, text(&case["fingerprint"]), "{case}");
        assert_eq!(Value::Object(entry.claims), case["claims"], "{case}");
    }
    for case in bad_lines {
        let err = parse_authorized_keys_line(text(&case["line"])).unwrap_err();
        assert_eq!(kind(&err.to_string()), kind(text(&case["error"])), "{case}");
    }
}

fn record(identity: Option<ResolvedIdentity>) -> Value {
    identity.map_or(
        Value::Null,
        |i| json!({"subject": i.subject, "claims": i.claims, "fingerprint": i.fingerprint}),
    )
}

#[tokio::test]
async fn resolvers() {
    let doc = load();
    assert!(doc["null_resolver"].is_null());
    assert!(NullResolver.resolve("x", b"", "").await.unwrap().is_none());

    let resolver = &doc["resolver"];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("authorized_keys");
    let lines: Vec<&str> = list(&resolver["file_lines"]).iter().map(text).collect();
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    let present = AuthorizedKeysFileResolver::new(&path);
    let missing = AuthorizedKeysFileResolver::new(dir.path().join("absent"));
    let fp = |name: &str| text(&resolver[name]).to_owned();
    for (name, file, fingerprint, user) in [
        ("alice", &present, fp("alice_fingerprint"), "alice"),
        (
            "alice_other_username",
            &present,
            fp("alice_fingerprint"),
            "mallory",
        ),
        ("bob", &present, fp("bob_fingerprint"), ""),
        ("revoked", &present, fp("revoked_fingerprint"), ""),
        ("unknown", &present, fp("unknown_fingerprint"), ""),
        ("missing_file", &missing, fp("alice_fingerprint"), ""),
    ] {
        let got = file.resolve(&fingerprint, b"", user).await.unwrap();
        assert_eq!(record(got), resolver["hits"][name], "{name}");
    }
}
