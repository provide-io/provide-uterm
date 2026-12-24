// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;

use serde_json::{json, Value};

use super::obj;
use crate::deckmux::canonical::{dumps_object, float_repr, COMPACT_SORTED, DEFAULT};
use crate::deckmux::identity::name_from_subject;
use crate::deckmux::{
    generate_color, identity_as_principal, parse_identity_frame, presence_from_identity, Principal,
    ResolvedIdentity,
};

fn parse(frame: Value) -> Option<ResolvedIdentity> {
    parse_identity_frame(&obj(frame), None)
}

fn identity(subject: &str, claims: Value) -> ResolvedIdentity {
    ResolvedIdentity {
        subject: subject.into(),
        claims: obj(claims),
        fingerprint: String::new(),
    }
}

#[test]
fn parse_happy_path() {
    let got = parse(json!({
        "type": "identity", "version": 1, "subject": "sre:alice",
        "claims": {"role": "oncall", "display_name": "Alice Liddell"},
        "fingerprint": "SHA256:abc", "transport": "ssh",
    }))
    .expect("identity");
    assert_eq!(got.subject, "sre:alice");
    assert_eq!(got.fingerprint, "SHA256:abc");
    assert_eq!(got.claims["role"], "oncall");
    assert_eq!(got.claims["display_name"], "Alice Liddell");
}

#[test]
fn parse_rejections() {
    for frame in [
        json!({"type": "resume", "subject": "x"}),
        json!({"subject": "x"}),
        json!({"type": "identity", "version": 99, "subject": "x"}),
        json!({"type": "identity", "subject": "x"}),
        json!({"type": "identity", "version": 1}),
        json!({"type": "identity", "version": 1, "subject": ""}),
        json!({"type": "identity", "version": 1, "subject": 42}),
        json!({"type": "identity", "version": 1.5, "subject": "x"}),
        json!({"type": "identity", "version": "1", "subject": "x"}),
        json!({"type": "identity", "version": false, "subject": "x"}),
        json!({"type": "identity", "version": [1], "subject": "x"}),
    ] {
        assert_eq!(parse(frame.clone()), None, "{frame}");
    }
}

#[test]
fn parse_version_forms() {
    // Python `version in {1}` accepts 1, 1.0 and True.
    for version in [json!(1), json!(1.0), json!(true)] {
        let frame = json!({"type": "identity", "version": version, "subject": "x"});
        assert!(parse(frame).is_some(), "{version}");
    }
}

#[test]
fn parse_claims_and_fingerprint_coercion() {
    for frame in [
        json!({"type": "identity", "version": 1, "subject": "x", "claims": "not a dict"}),
        json!({"type": "identity", "version": 1, "subject": "x"}),
        json!({"type": "identity", "version": 1, "subject": "x", "fingerprint": 12345}),
    ] {
        let got = parse(frame).expect("identity");
        assert!(got.claims.is_empty());
        assert_eq!(got.fingerprint, "");
    }
}

#[test]
fn parse_signature_required() {
    for frame in [
        json!({"type": "identity", "version": 1, "subject": "x"}),
        json!({"type": "identity", "version": 1, "subject": "x", "signature": "bad"}),
        json!({"type": "identity", "version": 1, "subject": "x", "signature": 7}),
    ] {
        assert_eq!(parse_identity_frame(&obj(frame), Some(b"my-secret")), None);
    }
    // An empty secret disables verification, as in Python.
    let frame = obj(json!({"type": "identity", "version": 1, "subject": "x"}));
    assert!(parse_identity_frame(&frame, Some(b"")).is_some());
}

// Signatures recorded from CPython: `hmac.new(b"k", canonical, sha256)` over
// `f"{version}:x:fp:ssh:{json.dumps(claims, sort_keys=True,
// separators=(",", ":"))}"`, each accepted by `parse_identity_frame`.
#[test]
fn signature_keeps_python_number_and_string_forms() {
    let cases = [
        (
            r#"{"n":1}"#,
            "1",
            "3fa4b8eba731869f8ae15de29941356299c623778a4d841ef979e3ddbcb52e5e", // pragma: allowlist secret
        ),
        (
            r#"{"n":1.0}"#,
            "1",
            "7bbc55e22a5b78ed15d4ece8c8852d4dad39936720b7d04b97143e474bbe3cd4", // pragma: allowlist secret
        ),
        (
            r#"{"b":1e16,"a":[-0.0,-0,1.5,1E-7],"é😀\u007f":null}"#,
            "1.0",
            "e86cceb902b9b60c4aa35dedb9eb5f0db40cf1dec1a25f7545f5caa9e032f93a", // pragma: allowlist secret
        ),
        (
            "{}",
            "true",
            "a361d819c76f537a52b78c6aced35f6230a6b3ac8e7d69dabe5a66d49202d0b6", // pragma: allowlist secret
        ),
    ];
    for (claims, version, signature) in cases {
        let claims: Value = serde_json::from_str(claims).expect("claims");
        let version: Value = serde_json::from_str(version).expect("version");
        let mut frame = obj(json!({
            "type": "identity", "version": version, "subject": "x", "fingerprint": "fp",
            "transport": "ssh", "claims": claims, "signature": signature,
        }));
        assert!(
            parse_identity_frame(&frame, Some(b"k")).is_some(),
            "{frame:?}"
        );
        frame.insert("signature".into(), signature.to_uppercase().into());
        assert_eq!(parse_identity_frame(&frame, Some(b"k")), None);
    }
}

#[test]
fn canonical_json() {
    let cases = [
        (json!({}), "{}"),
        (
            json!({"role": "oncall", "display_name": "Alice"}),
            r#"{"display_name":"Alice","role":"oncall"}"#,
        ),
        (json!({"v": null}), r#"{"v":null}"#),
        (json!({"v": [true, false]}), r#"{"v":[true,false]}"#),
        (json!({"v": 5}), r#"{"v":5}"#),
        // Python keeps a float a float (the Go port prints "3").
        (json!({"v": 3.0}), r#"{"v":3.0}"#),
        (json!({"v": 1.5}), r#"{"v":1.5}"#),
        (json!({"n": {"a": 1}}), r#"{"n":{"a":1}}"#),
        (json!({"v": "héllo"}), r#"{"v":"h\u00e9llo"}"#),
        (json!({"v": "\x01"}), r#"{"v":"\u0001"}"#),
        (
            json!({"v": "line\nbreak\ttab"}),
            r#"{"v":"line\nbreak\ttab"}"#,
        ),
        (
            json!({"v": "quote\"back\\slash"}),
            r#"{"v":"quote\"back\\slash"}"#,
        ),
        (json!({"v": "\x08\x0c\r"}), r#"{"v":"\b\f\r"}"#),
        (json!({"v": "😀"}), r#"{"v":"\ud83d\ude00"}"#),
        (json!({"v": "del\x7f"}), r#"{"v":"del\u007f"}"#),
    ];
    for (input, want) in cases {
        assert_eq!(
            dumps_object(&obj(input), COMPACT_SORTED, 4096).as_deref(),
            Some(want)
        );
    }
    assert_eq!(
        dumps_object(&obj(json!({"b": [1, 2], "a": {}})), DEFAULT, 4096).as_deref(),
        Some(r#"{"b": [1, 2], "a": {}}"#)
    );
}

// Expected values are CPython's `json.dumps(json.loads(text))`.
#[test]
fn canonical_numbers() {
    for (text, want) in [
        ("3.0", "3.0"),
        ("1e16", "1e+16"),
        ("1e-05", "1e-05"),
        ("0.0001", "0.0001"),
        ("-0.0", "-0.0"),
        ("-0", "0"),
        (
            "123456789012345678901234567890",
            "123456789012345678901234567890",
        ),
        ("1E5", "100000.0"),
        ("1e400", "Infinity"),
        ("-1e400", "-Infinity"),
        ("100.0", "100.0"),
        ("1.2345678901234567e+22", "1.2345678901234568e+22"),
        ("5e-324", "5e-324"),
        // Two shortest candidates: CPython takes the even one.
        ("-1113178120592002.25", "-1113178120592002.2"),
    ] {
        let value: Value = serde_json::from_str(&format!(r#"{{"v":{text}}}"#)).expect("json");
        assert_eq!(
            dumps_object(&obj(value), COMPACT_SORTED, 4096),
            Some(format!(r#"{{"v":{want}}}"#)),
            "{text}"
        );
    }
    assert_eq!(float_repr(f64::NAN), "NaN");
}

#[test]
fn presence_from_non_string_claims() {
    let id = identity(
        "sre:alice",
        json!({"display_name": 42, "display": null, "role": ["a", "b"]}),
    );
    let p = presence_from_identity(&id, "c", &HashSet::new(), "");
    assert_eq!(p.name, "alice");
    assert_eq!(p.role, "");
    assert_eq!(p.user_id, "sre:alice");
}

#[test]
fn presence_color_and_generated_name() {
    let none = HashSet::new();
    let p = presence_from_identity(&identity("x", json!({})), "probe-conn", &none, "");
    assert_eq!(p.color, generate_color("probe-conn", &none));
    // An empty subject tail falls back to the generated name.
    let p = presence_from_identity(&identity("role:", json!({})), "conn-5", &none, "");
    assert_eq!(p.name, crate::deckmux::generate_name("conn-5"));
}

#[test]
fn principal_display_name() {
    let id = identity("sre:alice", json!({"display_name": "Alice Liddell"}));
    let p = identity_as_principal(id.clone());
    assert_eq!(p.subject_id(), "sre:alice");
    assert_eq!(p.display_name(), Some("Alice Liddell"));
    assert_eq!(p.identity(), &id);
    for (subject, want) in [
        ("sre:alice", "alice"),
        ("alice", "alice"),
        ("role:", "role:"),
    ] {
        let p = identity_as_principal(identity(subject, json!({})));
        assert_eq!(p.display_name(), Some(want));
    }
}

#[test]
fn subject_names_and_claim_stripping() {
    assert_eq!(name_from_subject("alice"), Some("alice"));
    assert_eq!(name_from_subject("sre:alice"), Some("alice"));
    assert_eq!(name_from_subject("role:"), None);
    let id = identity("x", json!({"display_name": "\x1c x \t", "color": "   "}));
    let none = HashSet::new();
    let p = presence_from_identity(&id, "c", &none, "");
    assert_eq!(p.name, "x");
    assert_eq!(p.color, generate_color("c", &none));
}

#[test]
fn oversized_and_deep_claims_are_refused() {
    let mut deep = json!(1);
    for _ in 0..40 {
        deep = json!([deep]);
    }
    let frame = json!({"type": "identity", "version": 1, "subject": "x", "claims": {"d": deep}});
    assert_eq!(parse(frame), None);
    let big = "x".repeat(crate::deckmux::MAX_CLAIMS_BYTES);
    let frame = json!({"type": "identity", "version": 1, "subject": "x", "claims": {"b": big}});
    assert_eq!(parse(frame), None);
}

#[test]
fn debug_hides_claim_values() {
    let shown = format!("{:?}", identity("x", json!({"token": "hunter2"})));
    assert!(
        shown.contains("token") && !shown.contains("hunter2"),
        "{shown}"
    );
}

/// A property of the wire protocol, shared with Python: the signed string does
/// not escape `:`, so fields can be re-cut under one signature. Recorded from
/// `make_identity` / `parse_identity_frame` in `CPython`.
#[test]
fn colon_joined_signature_is_ambiguous_as_in_python() {
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::Mac>::new_from_slice(b"k").expect("key");
    hmac::Mac::update(&mut mac, b"1:sre:alice:fp:ssh:{}");
    let signature = hex::encode(hmac::Mac::finalize(mac).into_bytes());
    let frame = obj(json!({
        "type": "identity", "version": 1, "subject": "sre", "fingerprint": "alice",
        "transport": "fp:ssh", "claims": {}, "signature": signature,
    }));
    let got = parse_identity_frame(&frame, Some(b"k")).expect("verifies");
    assert_eq!(got.subject, "sre");
}
