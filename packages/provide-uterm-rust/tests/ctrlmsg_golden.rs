// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Differential replay of the control-message builders against CPython.

use provide_uterm::ctrlmsg::{
    canonical_json, make_identity, make_link_patterns, make_presence_update, make_resume,
    make_resume_failed, make_resume_ok, make_session_token, IdentityOptions, LinkPattern,
    LinkPatternRegistry, Payload,
};
use provide_uterm::pycompat::loads;
use serde_json::{json, Value};

const GO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-go/");
const TS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata/");

fn read(root: &str, name: &str) -> Value {
    loads(&std::fs::read_to_string(format!("{root}{name}")).unwrap()).unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn obj(value: &Value) -> Payload {
    value.as_object().unwrap().clone()
}

fn objs(value: &Value) -> Vec<Payload> {
    list(value).iter().map(obj).collect()
}

/// Compares canonical bytes, so `1` and `1.0` are a mismatch.
fn assert_same(label: &str, got: Payload, want: &Value) {
    assert_eq!(
        canonical_json(&Value::Object(got)),
        canonical_json(want),
        "{label}"
    );
}

#[test]
fn signature_corpus() {
    let corpus = read(GO, "ctrlmsg/testdata/signature_corpus.json");
    let rows = list(&corpus);
    assert_eq!(rows.len(), 544);
    for (i, row) in rows.iter().enumerate() {
        let claims = row["has_claims"]
            .as_bool()
            .unwrap()
            .then(|| obj(&loads(text(&row["claims_json"])).unwrap()));
        let options = IdentityOptions {
            claims,
            fingerprint: text(&row["fingerprint"]).to_owned(),
            transport: text(&row["transport"]).to_owned(),
            secret: text(&row["secret"]).as_bytes().to_vec(),
        };
        let msg = make_identity(text(&row["subject"]), options).unwrap();
        assert_eq!(
            msg["signature"], row["signature"],
            "row {i}: {}",
            row["claims_json"]
        );
    }
}

fn identity(
    subject: &str,
    claims: Value,
    fingerprint: &str,
    transport: &str,
    secret: &str,
) -> Payload {
    let options = IdentityOptions {
        claims: claims.as_object().cloned(),
        fingerprint: fingerprint.to_owned(),
        transport: transport.to_owned(),
        secret: secret.as_bytes().to_vec(),
    };
    make_identity(subject, options).unwrap()
}

fn links(entries: Value) -> Payload {
    make_link_patterns(&objs(&entries)).unwrap()
}

fn builder_calls() -> Vec<(&'static str, Payload)> {
    let none = Value::Null;
    vec![
        (
            "identity_default",
            make_identity("user:alice", IdentityOptions::default()).unwrap(),
        ),
        (
            "identity_full",
            identity(
                "user:bob",
                json!({"role": "admin", "org": "acme"}),
                "SHA256:abc123",
                "ws",
                "",
            ),
        ),
        (
            "identity_signed",
            identity(
                "user:alice",
                json!({"scope": ["write", "read"], "role": "admin"}),
                "SHA256:abc",
                "ws",
                "proxy-secret",
            ),
        ),
        (
            "identity_signed_no_claims",
            identity("user:alice", none, "fp", "ssh", "proxy-secret"),
        ),
        (
            "identity_unicode_claims",
            identity(
                "üser",
                json!({"name": "José", "arrow": "→", "n": 3}),
                "",
                "ssh",
                "s",
            ),
        ),
        (
            "identity_empty_claims_signed",
            identity("user:x", json!({}), "", "ssh", "k"),
        ),
        (
            "session_token_min",
            make_session_token("tok-abc", None).unwrap(),
        ),
        (
            "session_token_player",
            make_session_token("tok-xyz", Some(42)).unwrap(),
        ),
        (
            "session_token_player_zero",
            make_session_token("tok", Some(0)).unwrap(),
        ),
        ("resume_min", make_resume("resume-tok", None).unwrap()),
        (
            "resume_player",
            make_resume("resume-tok", Some(15)).unwrap(),
        ),
        ("resume_ok", make_resume_ok()),
        ("resume_failed_none", make_resume_failed(None)),
        (
            "resume_failed_reason",
            make_resume_failed(Some("token expired")),
        ),
        ("resume_failed_empty", make_resume_failed(Some(""))),
        (
            "link_single",
            links(json!([{"pattern": r"\bsector\b", "action": "cmd"}])),
        ),
        (
            "link_multi",
            links(json!([
                {"pattern": "alpha", "action": "cmd"},
                {"pattern": "beta", "action": "url"},
                {"pattern": "gamma", "action": "key"},
            ])),
        ),
        (
            "link_all_optional",
            links(json!([{
                "pattern": r"\d+", "action": "url", "id": "p.num", "flags": "gi", "group": 1,
                "payload": "https://example.com/", "hover": "Open link", "class": "external-link",
            }])),
        ),
        (
            "link_line_contains",
            links(
                json!([{"pattern": r"\((\d+)\)", "action": "cmd", "line_contains": "Warps to Sector"}]),
            ),
        ),
        ("link_empty", links(json!([]))),
        ("presence_min", make_presence_update("u1", &Payload::new())),
        (
            "presence_fields",
            make_presence_update("u2", &obj(&json!({"scroll_line": 42, "cursor_col": 10}))),
        ),
    ]
}

#[test]
fn builder_golden() {
    let golden = read(GO, "ctrlmsg/testdata/builder_golden.json");
    let calls = builder_calls();
    assert_eq!(golden.as_object().unwrap().len(), calls.len());
    for (name, got) in calls {
        assert_same(name, got, &golden[name]);
    }
}

#[test]
fn conformance_identity_signatures() {
    let vectors = read(GO, "conformance/testdata/vectors.json");
    let cases = list(&vectors["identity_signature"]);
    assert_eq!(cases.len(), 3);
    for case in cases {
        let got = identity(
            text(&case["subject"]),
            case["claims"].clone(),
            "",
            "ssh",
            text(&case["secret"]),
        );
        assert_same(text(&case["subject"]), got, &case["frame"]);
    }
}

#[test]
fn typescript_corpus_builders() {
    let corpus = read(TS, "ctrlmsg_golden.json");
    let identities = list(&corpus["identity"]);
    assert_eq!(identities.len(), 24);
    for case in identities {
        let got = identity(
            text(&case["subject"]),
            case["claims"].clone(),
            case["fingerprint"].as_str().unwrap_or(""),
            case["transport"].as_str().unwrap_or("ssh"),
            case["secret"].as_str().unwrap_or(""),
        );
        assert_same(text(&case["name"]), got, &case["frame"]);
    }
    for case in list(&corpus["session_token"]) {
        let got = make_session_token(text(&case["token"]), case["player_id"].as_i64()).unwrap();
        assert_same("session_token", got, &case["frame"]);
    }
    for case in list(&corpus["resume"]) {
        let got = make_resume(text(&case["token"]), case["player_id"].as_i64()).unwrap();
        assert_same("resume", got, &case["frame"]);
    }
    assert_same("resume_ok", make_resume_ok(), &corpus["resume_ok"]);
    for case in list(&corpus["resume_failed"]) {
        assert_same(
            "resume_failed",
            make_resume_failed(case["reason"].as_str()),
            &case["frame"],
        );
    }
    for case in list(&corpus["presence_update"]) {
        let got = make_presence_update(text(&case["user_id"]), &obj(&case["fields"]));
        assert_same("presence_update", got, &case["frame"]);
    }
    for case in list(&corpus["link_patterns"]) {
        assert_same(
            text(&case["name"]),
            links(case["entries"].clone()),
            &case["frame"],
        );
    }
    for case in list(&corpus["link_pattern_rejects"]) {
        let err = make_link_patterns(&objs(&case["entries"]))
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with(text(&case["error_prefix"])),
            "{}: {err}",
            case["name"]
        );
    }
}

#[test]
fn typescript_corpus_registry() {
    let corpus = read(TS, "ctrlmsg_golden.json");
    let steps = &corpus["registry"]["steps"];
    let registry = LinkPatternRegistry::new();
    let link = |pattern: &str, action: &str| LinkPattern::new(pattern, action).unwrap();
    let mut seen = 0;
    let mut check = || {
        assert_same(
            text(&steps[seen]["step"]),
            registry.sync_payload(),
            &steps[seen]["payload"],
        );
        seen += 1;
    };
    // The calls gen_ctrlmsg_golden.py makes, in order.
    check();
    registry.register(link("a", "cmd").with_id("one"));
    check();
    registry.register(link("b", "url").with_id("two"));
    check();
    registry.register(link("a2", "key").with_id("one"));
    check();
    registry.register(link("c", "focus"));
    registry.register(link("d", "focus"));
    check();
    assert!(registry.unregister("two"));
    check();
    assert!(!registry.unregister("nope"));
    check();
    registry.clear();
    check();
    registry.register(link("e", "cmd"));
    check();
    assert_eq!(seen, list(steps).len());
}

#[test]
fn typescript_corpus_pattern_entries() {
    let corpus = read(TS, "ctrlmsg_golden.json");
    let p = |action: &str| LinkPattern::new("p", action).unwrap();
    // The cases gen_ctrlmsg_golden.py builds, in order.
    let patterns = [
        p("cmd"),
        p("url").with_id("x"),
        p("cmd").with_flags("gi"),
        p("cmd").with_flags("g"),
        p("cmd").with_group(2),
        p("cmd").with_group(0),
        p("cmd").with_payload("$1"),
        p("cmd").with_payload(""),
        p("cmd").with_hover("h"),
        p("cmd").with_class("c"),
        p("cmd")
            .with_id("x")
            .with_flags("i")
            .with_group(1)
            .with_payload("a")
            .with_hover("b")
            .with_class("c"),
    ];
    let entries = list(&corpus["pattern_entries"]);
    assert_eq!(entries.len(), patterns.len());
    for (pattern, case) in patterns.iter().zip(entries) {
        assert_same("entry", pattern.to_frame_entry(), &case["entry"]);
    }
}
