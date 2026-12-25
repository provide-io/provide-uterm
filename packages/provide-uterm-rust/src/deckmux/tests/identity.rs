// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;

use serde_json::{json, Value};

use super::obj;
use crate::ctrlmsg::{make_identity, IdentityOptions};
use crate::deckmux::identity::name_from_subject;
use crate::deckmux::{
    generate_color, identity_as_principal, parse_identity_frame, presence_from_identity, Principal,
    ResolvedIdentity,
};
use crate::pycompat::{dumps_map, json_float, DumpsOptions};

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

// Signatures recorded from CPython: `hmac.new(b"k", identity_signature_payload(
// version=..., subject="x", fingerprint="fp", transport="ssh", claims=...),
// sha256)`.
#[test]
fn signature_keeps_python_number_and_string_forms() {
    let cases = [
        (
            r#"{"n":1}"#,
            "1",
            "d59eff4ecc1262cb8906365eaf7c1ea6116cf65965cf4913319fe53bc6640ed0", // pragma: allowlist secret
        ),
        (
            r#"{"n":1.0}"#,
            "1",
            "ed386766b9cd32c1efc67ff23216d18a38f2912173dff058a7afd5aa94102099", // pragma: allowlist secret
        ),
        (
            r#"{"b":1e16,"a":[-0.0,-0,1.5,1E-7],"é😀\u007f":null}"#,
            "1.0",
            "5bfa001ae7f7714c03da4ea2c9879bd9c36957ba04bd136c3030b7e328656cbe", // pragma: allowlist secret
        ),
        (
            "{}",
            "true",
            "e291e5b1c48b79770861b3800ddd2e8dbef5ebec8dd7ff8c626f1364ddf49c87", // pragma: allowlist secret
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

/// Whatever a field holds, the frame is an identity or it is not: nothing
/// panics, and a signature that is not the expected hex text never verifies.
#[test]
fn hostile_fields_are_no_identity() {
    let signed = make_identity(
        "x",
        IdentityOptions {
            secret: b"k".to_vec(),
            ..IdentityOptions::default()
        },
    )
    .expect("signed");
    let with = |field: &str, value: &Value| {
        let mut frame = signed.clone();
        frame.insert(field.into(), value.clone());
        frame
    };
    let odd = [
        json!(null),
        json!(false),
        json!(7),
        json!(1.5),
        json!([1]),
        json!([[1], {"a": []}]),
        json!({"1": 1}),
        json!(""),
        json!("é"),
        json!("ſ".repeat(64)),
        json!("é".repeat(32)),
        json!("\u{0}"),
    ];
    for value in &odd {
        for field in ["type", "version", "subject", "signature"] {
            // A subject may be any non-empty text, but not under this signature.
            let frame = with(field, value);
            assert_eq!(
                parse_identity_frame(&frame, Some(b"k")),
                None,
                "{field}: {value}"
            );
        }
        for field in ["type", "version"] {
            assert_eq!(parse_identity_frame(&with(field, value), None), None);
        }
        // An unusable optional field counts as empty, here as signed.
        for field in ["fingerprint", "claims"] {
            let usable = value.is_string() && field == "fingerprint"
                || value.is_object() && field == "claims";
            let got = parse_identity_frame(&with(field, value), Some(b"k"));
            assert_eq!(got.is_some(), !usable || *value == "", "{field}: {value}");
        }
        // The frame was signed for "ssh".
        assert_eq!(
            parse_identity_frame(&with("transport", value), Some(b"k")),
            None
        );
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
        assert_eq!(dumps_map(&obj(input), &DumpsOptions::CANONICAL), want);
    }
    assert_eq!(
        dumps_map(
            &obj(json!({"b": [1, 2], "a": {}})),
            &DumpsOptions::PYTHON_DEFAULT
        ),
        r#"{"b": [1, 2], "a": {}}"#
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
            dumps_map(&obj(value), &DumpsOptions::CANONICAL),
            format!(r#"{{"v":{want}}}"#),
            "{text}"
        );
    }
    assert_eq!(json_float(f64::NAN), "NaN");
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

/// The quoting fixes where each field ends, so text moved from one to the next
/// changes the signature.
#[test]
fn fields_cannot_be_recut_under_one_signature() {
    let sign = |subject: &str, fingerprint: &str| {
        let options = IdentityOptions {
            fingerprint: fingerprint.into(),
            secret: b"k".to_vec(),
            ..IdentityOptions::default()
        };
        make_identity(subject, options).expect("signed")
    };
    let whole = sign("sre:alice", "");
    let mut recut = sign("sre", "alice:");
    assert_ne!(whole["signature"], recut["signature"]);
    assert!(parse_identity_frame(&recut, Some(b"k")).is_some());
    recut.insert("signature".into(), whole["signature"].clone());
    assert_eq!(parse_identity_frame(&recut, Some(b"k")), None);
}

/// The claims bound: six bytes of escape for each byte of the reference's 1 MiB
/// frame.
#[test]
fn claims_are_bounded() {
    assert_eq!(crate::deckmux::identity::MAX_CLAIMS_BYTES, 6_291_456);
}
