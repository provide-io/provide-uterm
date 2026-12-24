// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::thread;

use serde_json::json;

use super::*;
use crate::controlchannel::{encode_control_frame, Chunk, Decoder};

fn obj(value: Value) -> Payload {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// Encodes and decodes a payload, asserting it survives unchanged.
fn assert_round_trips(payload: &Payload) {
    let events = Decoder::default()
        .feed(&encode_control_frame(payload))
        .unwrap();
    assert_eq!(events, [Chunk::Control(payload.clone())]);
}

fn links(entries: Value) -> Result<Payload, CtrlMsgError> {
    let entries: Vec<Payload> = entries
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(obj)
        .collect();
    make_link_patterns(&entries)
}

fn link(pattern: &str, action: &str) -> LinkPattern {
    LinkPattern::new(pattern, action).unwrap()
}

#[test]
fn identity_default_shape() {
    let msg = make_identity("user:alice", IdentityOptions::default()).unwrap();
    assert_eq!(
        encode_control_frame(&msg)[11..],
        *r#"{"type":"identity","version":1,"subject":"user:alice","fingerprint":"","transport":"ssh"}"#
    );
}

#[test]
fn identity_with_every_field_round_trips() {
    let msg = make_identity(
        "user:bob",
        IdentityOptions {
            claims: Some(obj(json!({"role": "admin", "org": "acme"}))),
            fingerprint: "SHA256:abc123".to_owned(),
            transport: "ws".to_owned(),
            secret: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(
        Value::Object(msg.clone()),
        json!({
            "type": "identity", "version": 1, "subject": "user:bob", "fingerprint": "SHA256:abc123",
            "transport": "ws", "claims": {"role": "admin", "org": "acme"},
        })
    );
    assert_round_trips(&msg);
}

#[test]
fn empty_required_strings_are_errors() {
    assert_eq!(
        make_identity("", IdentityOptions::default())
            .unwrap_err()
            .to_string(),
        "make_identity: 'subject' must be a non-empty string"
    );
    assert_eq!(
        make_session_token("", None).unwrap_err().to_string(),
        "make_session_token: 'token' must be a non-empty string"
    );
    assert_eq!(
        make_resume("", None).unwrap_err().to_string(),
        "make_resume: 'token' must be a non-empty string"
    );
}

#[test]
fn empty_secret_leaves_the_message_unsigned() {
    let sign = |secret: &[u8], claims| {
        let options = IdentityOptions {
            secret: secret.to_vec(),
            claims,
            ..IdentityOptions::default()
        };
        make_identity("user:x", options).unwrap()
    };
    assert!(!sign(b"", None).contains_key("signature"));
    // Absent and empty claims sign the same bytes but differ in presence.
    let (absent, empty) = (sign(b"k", None), sign(b"k", Some(Payload::new())));
    assert!(!absent.contains_key("claims"));
    assert_eq!(empty["claims"], json!({}));
    assert_eq!(absent["signature"], empty["signature"]);
}

#[test]
fn int_and_float_claims_sign_differently() {
    let signature = |claims: &str| {
        let options = IdentityOptions {
            claims: Some(obj(crate::pycompat::loads(claims).unwrap())),
            secret: b"k".to_vec(),
            ..IdentityOptions::default()
        };
        make_identity("u", options).unwrap()["signature"].clone()
    };
    assert_ne!(signature(r#"{"n":1}"#), signature(r#"{"n":1.0}"#));
    assert_eq!(signature(r#"{"n":1.0}"#), signature(r#"{"n":1.00}"#));
}

#[test]
fn token_messages() {
    for (msg, want) in [
        (
            make_session_token("t", None),
            json!({"type": "session_token", "token": "t"}),
        ),
        (
            make_session_token("t", Some(0)),
            json!({"type": "session_token", "token": "t", "player_id": 0}),
        ),
        (
            make_resume("t", None),
            json!({"type": "resume", "token": "t"}),
        ),
        (
            make_resume("t", Some(15)),
            json!({"type": "resume", "token": "t", "player_id": 15}),
        ),
        (Ok(make_resume_ok()), json!({"type": "resume_ok"})),
        (
            Ok(make_resume_failed(None)),
            json!({"type": "resume_failed"}),
        ),
        (
            Ok(make_resume_failed(Some(""))),
            json!({"type": "resume_failed", "reason": ""}),
        ),
    ] {
        let msg = msg.unwrap();
        assert_round_trips(&msg);
        assert_eq!(Value::Object(msg), want);
    }
}

#[test]
fn link_patterns_keep_order_and_accept_every_action() {
    let entries = json!([
        {"pattern": "a", "action": "cmd"},
        {"pattern": "b", "action": "url", "group": "named"},
        {"pattern": "c", "action": "key", "group": 1, "payload": {"any": [1]}},
        {"pattern": "d", "action": "focus", "line_contains": "Warps"},
    ]);
    let msg = links(entries.clone()).unwrap();
    assert_round_trips(&msg);
    assert_eq!(msg["patterns"], entries);
    assert_eq!(links(json!([])).unwrap()["patterns"], json!([]));
}

#[test]
fn null_link_pattern_optionals_are_dropped() {
    let msg =
        links(json!([{"pattern": "p", "action": "cmd", "id": null, "payload": null}])).unwrap();
    assert_eq!(msg["patterns"], json!([{"pattern": "p", "action": "cmd"}]));
}

#[test]
fn link_pattern_validation_errors() {
    let cases = [
        (json!([{"action": "cmd"}]), "entry[0] is invalid: field 'pattern' is required"),
        (json!([{"pattern": "x"}]), "entry[0] is invalid: field 'action' is required"),
        (
            json!([{"pattern": "x", "action": "teleport"}]),
            "entry[0] is invalid: field 'action' is invalid ('teleport'); must be one of [cmd focus key url]",
        ),
        (
            json!([{"pattern": "x", "action": "cmd", "bogus": 1}]),
            "entry[0] is invalid: unknown field 'bogus'",
        ),
        (
            json!([{"pattern": "good", "action": "cmd"}, {"action": "cmd"}]),
            "entry[1] is invalid: field 'pattern' is required",
        ),
        (
            json!([{"pattern": 7, "action": "cmd"}]),
            "entry[0] is invalid: field 'pattern' must be a string",
        ),
        (
            json!([{"pattern": null, "action": "cmd"}]),
            "entry[0] is invalid: field 'pattern' must be a string",
        ),
        (
            json!([{"pattern": "x", "action": 7}]),
            "entry[0] is invalid: field 'action' must be a string",
        ),
        (
            json!([{"pattern": "x", "action": "cmd", "group": 1.5}]),
            "entry[0] is invalid: field 'group' must be an int or string",
        ),
        (
            json!([{"pattern": "x", "action": "cmd", "group": true}]),
            "entry[0] is invalid: field 'group' must be an int or string",
        ),
    ];
    for (entries, want) in cases {
        assert_eq!(
            links(entries).unwrap_err().to_string(),
            format!("make_link_patterns: {want}")
        );
    }
}

#[test]
fn presence_update_merges_fields_and_drops_nulls() {
    let fields = obj(json!({"scroll_line": 42, "cursor_col": null, "typing": false}));
    let msg = make_presence_update("u1", &fields);
    assert_round_trips(&msg);
    assert_eq!(
        Value::Object(msg),
        json!({"type": "presence_update", "user_id": "u1", "scroll_line": 42, "typing": false})
    );
}

#[test]
fn link_pattern_defaults_and_validation() {
    let p = link(r"\d+", "url");
    assert_eq!((p.id.as_deref(), p.flags.as_str(), p.group), (None, "g", 0));
    assert_eq!(
        Value::Object(p.to_frame_entry()),
        json!({"pattern": r"\d+", "action": "url"})
    );
    assert_eq!(
        LinkPattern::new("x", "explode").unwrap_err().to_string(),
        "invalid action 'explode'; must be one of ['cmd', 'focus', 'key', 'url']"
    );
}

#[test]
fn frame_entry_omits_defaults() {
    let explicit_defaults = link("x", "cmd")
        .with_flags("g")
        .with_group(0)
        .with_payload("")
        .with_hover("")
        .with_class("");
    assert_eq!(
        explicit_defaults.to_frame_entry(),
        link("x", "cmd").to_frame_entry()
    );

    let full = link(r"\((\d{1,5})\)", "cmd")
        .with_id("sector-nav")
        .with_flags("gi")
        .with_group(1)
        .with_payload("$1\r")
        .with_hover("Warp to sector $1")
        .with_class("sector");
    assert_eq!(
        Value::Object(full.to_frame_entry()),
        json!({
            "pattern": r"\((\d{1,5})\)", "action": "cmd", "id": "sector-nav", "flags": "gi",
            "group": 1, "payload": "$1\r", "hover": "Warp to sector $1", "class": "sector",
        })
    );
}

#[test]
fn registry_keeps_insertion_order_and_replaces_in_place() {
    let registry = LinkPatternRegistry::new();
    for name in ["a", "b", "c"] {
        registry.register(link(name, "cmd").with_id(name));
    }
    registry.register(link("b-updated", "url").with_id("b"));
    let names: Vec<String> = registry.get_all().into_iter().map(|p| p.pattern).collect();
    assert_eq!(names, ["a", "b-updated", "c"]);

    let payload = registry.sync_payload();
    assert_eq!(payload["type"], "link_patterns");
    assert_eq!(payload["patterns"][1]["pattern"], "b-updated");
    // Building the payload changes nothing.
    assert_eq!(registry.sync_payload(), payload);

    assert!(registry.unregister("b"));
    assert!(!registry.unregister("b"));
    registry.clear();
    assert_eq!(registry.sync_payload()["patterns"], json!([]));
}

#[test]
fn patterns_without_an_id_accumulate() {
    let registry = LinkPatternRegistry::new();
    registry.register(link("a", "cmd"));
    registry.register(link("a", "cmd"));
    assert!(!registry.unregister("0"));
    assert_eq!(registry.get_all().len(), 2);
}

#[test]
fn registry_is_shareable_between_threads() {
    let registry = LinkPatternRegistry::new();
    thread::scope(|scope| {
        for i in 0..10 {
            let registry = &registry;
            scope.spawn(move || {
                registry.register(link("x", "cmd").with_id(format!("p{i}")));
                registry.sync_payload();
                if i % 2 == 0 {
                    assert!(registry.unregister(&format!("p{i}")));
                }
            });
        }
    });
    assert_eq!(registry.get_all().len(), 5);
}
