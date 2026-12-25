// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Go port's unit tests for the codec, the body encoder and the gate
//! (`protocol_test.go`, `httpproxy_test.go`, `intercept_test.go`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use provide_uterm::tunnelclient::*;
use serde_json::{json, Map, Value};

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

#[test]
fn frame_helpers_and_control_errors() {
    assert_eq!(decode_frame(&[1]), Err(ProtocolError::FrameTooShort));
    assert_eq!(decode_frame(&[]), Err(ProtocolError::FrameTooShort));
    let control = decode_frame(&[CHANNEL_CONTROL, FLAG_EOF]).expect("frame");
    assert!(control.is_eof() && control.is_control());
    let data = decode_frame(&[CHANNEL_DATA, FLAG_DATA]).expect("frame");
    assert!(!data.is_eof() && !data.is_control());

    assert_eq!(
        encode_control(&object(&json!({"no": "type"}))),
        Err(ProtocolError::MissingType)
    );
    let wire = encode_control(&object(&json!({"type": "ping"}))).expect("encode");
    assert_eq!(wire, b"\x00\x00{\"type\":\"ping\"}");
    assert_eq!(
        decode_control(b"not json"),
        Err(ProtocolError::InvalidControl)
    );
    assert_eq!(decode_control(b"\xff"), Err(ProtocolError::InvalidControl));
    // The reference refuses these; the Go port lets `null` through.
    for scalar in [&b"null"[..], b"[1]", b"3"] {
        assert_eq!(decode_control(scalar), Err(ProtocolError::ControlNotObject));
    }
}

#[test]
fn bodies_and_log_lines() {
    assert_eq!(encode_body(b"", "text/plain").len(), 1);
    let text = encode_body(b"hello", "text/plain; charset=utf-8");
    assert_eq!(
        Value::Object(text),
        json!({"body_size": 5, "body_b64": "aGVsbG8="})
    );
    for binary in [
        "image/png",
        "application/octet-stream",
        "font/woff2",
        "APPLICATION/PDF",
    ] {
        let fields = encode_body(&[1, 2], binary);
        assert_eq!(fields["body_binary"], true, "{binary}");
        assert!(!fields.contains_key("body_b64"));
    }
    let big = encode_body(&vec![b'a'; BODY_MAX_BYTES + 1], "text/plain");
    assert_eq!(big["body_truncated"], true);

    assert_eq!(
        format_log_line("GET", "/api", None, None, 12),
        "\u{2192} GET /api (12B)"
    );
    assert_eq!(
        format_log_line("GET", "/api", Some(200), Some(42.0), 2048),
        "\u{2190} 200 GET /api (42ms, 2.0KB)"
    );
    assert_eq!(
        format_log_line("POST", "/x", Some(500), None, 3 * 1024 * 1024),
        "\u{2190} 500 POST /x (?, 3.0MB) \u{26a0}"
    );
    assert_eq!(
        format_log_line("G\u{1b}", "/\n", None, None, 1536),
        "\u{2192} G\\u{1b} /\\n (1.5KB)"
    );
}

#[test]
fn modify_coerces_values_as_python_str_does() {
    let decision = parse_action_message(&object(&json!({
        "action": "modify",
        "headers": {
            "X-Custom": "keep", "Host": "evil.example", "Count": 3, "Whole": 3.0,
            "Half": 1.5, "Flag": true, "Off": false, "Nothing": null,
            "List": [1, "a", [null]], "Map": {"k": 2},
        },
        "body_b64": "bmV3LWJvZHk=",
    })));
    let headers = decision.headers.expect("headers");
    let want = [
        ("Count", "3"),
        ("Flag", "True"),
        ("Half", "1.5"),
        ("List", "[1, 'a', [None]]"),
        ("Map", "{'k': 2}"),
        ("Nothing", "None"),
        ("Off", "False"),
        ("Whole", "3.0"),
        ("X-Custom", "keep"),
    ];
    let got: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(got, want);
    assert_eq!(decision.body.as_deref(), Some(&b"new-body"[..]));
}

#[test]
fn bad_base64_is_ignored_and_dropped_names_are_sorted() {
    for bad in ["!!!not base64!!!", "aGVsbG8", "aGVs\nbG8=", "="] {
        let msg = object(&json!({"action": "modify", "body_b64": bad}));
        assert_eq!(parse_action_message(&msg).body, None, "{bad}");
    }
    // Trailing bits are not checked, as in Python.
    let loose = object(&json!({"action": "modify", "body_b64": "aGVsbG9="}));
    assert_eq!(
        parse_action_message(&loose).body.as_deref(),
        Some(&b"hello"[..])
    );
    let raw = [("Cookie", "a"), ("Connection", "keep-alive"), ("Ok", "1")];
    let (_, dropped) = sanitize_headers(raw.map(|(k, v)| (k.to_owned(), v.to_owned())));
    assert_eq!(dropped, ["Connection", "Cookie"]);
}

#[tokio::test(start_paused = true)]
async fn gate_waits_resolves_and_times_out() {
    let gate = Arc::new(InterceptGate::new(5.0, "forward"));
    let waiting = tokio::spawn({
        let gate = gate.clone();
        async move { gate.await_decision("r1").await }
    });
    while gate.pending_count() == 0 {
        tokio::task::yield_now().await;
    }
    assert!(gate.resolve("r1", Action::Drop.into()));
    assert_eq!(waiting.await.expect("join").action, Action::Drop);
    assert!(!gate.resolve("r1", Action::Forward.into()));
    assert_eq!(gate.pending_count(), 0);

    // Cancelled or overdue waits get the timeout action.
    let gate = InterceptGate::new(1.0, "drop");
    let cancelled = gate.register("a").wait_or(async {}).await;
    assert_eq!(cancelled.action, Action::Drop);
    let start = tokio::time::Instant::now();
    assert_eq!(gate.await_decision("b").await.action, Action::Drop);
    assert!(start.elapsed().as_secs_f64() >= 1.0);
    assert_eq!(gate.pending_count(), 0);

    gate.set_enabled(true);
    gate.set_inspect_enabled(false);
    assert!(gate.enabled() && !gate.inspect_enabled());
}

#[tokio::test]
async fn a_withdrawn_or_replaced_waiter_leaves_the_gate_consistent() {
    let gate = InterceptGate::new(30.0, "forward");
    drop(gate.register("r"));
    assert_eq!(gate.pending_count(), 0);
    let first = gate.register("r");
    let second = gate.register("r");
    // Dropping the superseded waiter must not withdraw its successor.
    drop(first);
    assert_eq!(gate.pending_count(), 1);
    assert!(gate.resolve("r", Action::Drop.into()));
    assert_eq!(second.wait().await.action, Action::Drop);
}

#[tokio::test]
async fn a_full_gate_applies_the_timeout_action_at_once() {
    let gate = InterceptGate::new(30.0, "drop");
    let held: Vec<_> = (0..MAX_PENDING)
        .map(|i| gate.register(&i.to_string()))
        .collect();
    assert_eq!(gate.await_decision("over").await.action, Action::Drop);
    assert_eq!(gate.cancel_all(Action::Forward), held.len());
}

#[test]
fn registration_responses() {
    let info = TunnelInfo::parse(br#"{"tunnel_id":"t","session_id":"s"}"#).expect("info");
    assert_eq!(info.resolved_tunnel_id(), "t");
    for bad in [&b"null"[..], b"\xff", b"{", br#"{"tunnel_id":[]}"#] {
        assert_eq!(TunnelInfo::parse(bad), None);
    }
}
