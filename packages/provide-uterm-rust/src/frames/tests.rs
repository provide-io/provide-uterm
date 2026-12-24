// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use proptest::prelude::*;
use serde_json::{json, Value};

use super::codec::ALL_TYPES;
use super::*;
use crate::pycompat::strategies;

/// One or more wire payloads per frame type, minimal and full. Each decodes
/// and re-encodes to itself.
fn samples() -> Vec<Value> {
    vec![
        json!({"type": "term", "data": "hi\u{1b}[0m", "ts": 1.5}),
        json!({"type": "term", "data": ""}),
        json!({"type": "input", "data": "ls\n", "ts": 2.5}),
        json!({"type": "snapshot_req", "ts": 3.5}),
        json!({"type": "snapshot", "screen": "s"}),
        json!({
            "type": "snapshot", "screen": "a\nb", "cursor": {"x": 1, "y": 2}, "cols": 80, "rows": 25,
            "screen_hash": "h", "cursor_at_end": true, "has_trailing_space": false,
            "prompt_detected": {"prompt_id": "shell", "confidence": 0.5}, "raw_tail": "tail", "ts": 4.5,
            "chunks_read": 3, "bytes_read": 40,
        }),
        json!({"type": "control", "action": "pause", "owner": "o", "lease_s": 30.0, "ts": 5.5}),
        json!({"type": "hijack_state", "hijacked": false}),
        json!({
            "type": "hijack_state", "hijacked": true, "owner": "alice", "lease_expires_at": 99.5,
            "input_mode": "raw",
        }),
        json!({"type": "hijack_request", "token": "t", "ts": 6.5}),
        json!({"type": "hijack_release", "ts": 7.5}),
        json!({"type": "hijack_step"}),
        json!({"type": "worker_connected", "worker_id": "w1", "ts": 8.5}),
        json!({"type": "worker_disconnected", "worker_id": "w1", "ts": 9.5}),
        json!({"type": "worker_hello", "mode": "raw", "ts": 10.5}),
        json!({"type": "heartbeat", "ts": 11.5}),
        json!({"type": "heartbeat_ack", "lease_expires_at": 0.0, "ts": 12.5}),
        json!({"type": "ping", "ts": 13.5}),
        json!({"type": "pong"}),
        json!({"type": "hello"}),
        json!({
            "type": "hello", "worker_id": "w1", "can_hijack": true, "hijacked": false, "hijacked_by_me": false,
            "worker_online": true, "input_mode": "raw", "role": "operator", "hijack_control": "lease",
            "hijack_step_supported": true, "capabilities": {"inspect": true}, "resume_supported": true,
            "resume_token": "rt", "resumed": false, "protocol_version": 2,
            "protocol": {"selected": 2, "server_min": 1, "server_max": 2}, "ts": 14.5,
        }),
        json!({"type": "resume", "token": "tok", "player_id": 2}),
        json!({
            "type": "identity", "version": 2, "subject": "user:alice", "fingerprint": "SHA256:fp",
            "transport": "ws", "claims": {"role": "admin"}, "signature": "sig", "custom": "x",
        }),
        json!({"type": "session_token", "token": "tok", "player_id": 3}),
        json!({"type": "resume_ok"}),
        json!({"type": "resume_failed", "reason": "expired"}),
        json!({"type": "link_patterns", "patterns": [
            {"pattern": r"foo(\d+)", "action": "cmd", "id": "p1", "group": 1, "payload": "run {1}"},
            {
                "pattern": r"https?://\S+", "action": "url", "flags": "i", "group": "g", "hover": "open",
                "line_contains": "http", "class": "link",
            },
        ]}),
        json!({"type": "analysis", "formatted": "f", "raw": {"k": ["a", "b"]}, "ts": 15.5}),
        json!({"type": "analysis", "formatted": "f"}),
        json!({
            "type": "error", "message": "boom", "reason": "protocol_mismatch", "client_min": 1,
            "client_max": 2, "server_min": 3, "server_max": 4,
        }),
        json!({"type": "error", "message": ""}),
        json!({"type": "status"}),
        json!({"type": "status", "ts": 16.5, "cpu": 12.5, "tag": "ok", "nothing": null}),
        json!({"type": "input_mode_changed", "input_mode": "cooked", "ts": 17.5}),
        json!({"type": "approval_pending", "command": "rm -rf /", "request_id": "r1", "expires_at": 0.0}),
        json!({"type": "approval_resolved", "outcome": "denied", "request_id": "r1"}),
        json!({"type": "presence_update"}),
        json!({"type": "presence_update", "user_id": "u1", "typing": true, "scroll_line": 5}),
        json!({"type": "presence_sync"}),
        json!({
            "type": "presence_sync", "users": [{"id": "u1"}, {"id": "u2"}], "config": {"max": 4},
            "owner_id": "u1", "epoch": 3.0,
        }),
        json!({"type": "presence_leave", "user_id": "u1", "ts": 18.5}),
        json!({
            "type": "control_transfer", "from_user_id": "a", "to_user_id": "b", "reason": "idle",
            "queued_keys": "qq",
        }),
    ]
}

fn decode(value: &Value) -> Result<AnyFrame, FrameError> {
    decode_frame(value.to_string().as_bytes())
}

fn encode_again(frame: &AnyFrame) -> Value {
    serde_json::from_str(&encode_frame(frame.as_frame()).unwrap()).unwrap()
}

#[test]
fn every_frame_type_round_trips() {
    let mut seen = BTreeSet::new();
    for sample in samples() {
        let frame = decode(&sample).unwrap();
        assert_eq!(encode_again(&frame), sample);
        assert_eq!(frame.as_frame().frame_type(), sample["type"]);
        seen.insert(frame.as_frame().frame_type());
    }
    assert_eq!(seen, ALL_TYPES.iter().copied().collect());
    assert_eq!(ALL_TYPES.len(), 33);
}

#[test]
fn unknown_field_policy() {
    for sample in samples() {
        let mut mutated = sample.clone();
        mutated["bogus__"] = json!(1.25);
        let kind = sample["type"].as_str().unwrap();
        match kind {
            "identity" | "status" | "presence_update" | "presence_sync" => {
                assert_eq!(encode_again(&decode(&mutated).unwrap()), mutated);
            }
            "hello" => assert_eq!(encode_again(&decode(&mutated).unwrap()), sample),
            _ => {
                let err = decode(&mutated).unwrap_err();
                assert!(
                    matches!(&err, FrameError::UnknownField { field, .. } if field == "bogus__")
                );
                assert!(err.to_string().contains(kind), "{err}");
            }
        }
    }
}

#[test]
fn decode_errors() {
    for bad in [
        "not json",
        "[1,2]",
        r#"{"type":5}"#,
        r#"{"type":"nope"}"#,
        r#"{"data":"x"}"#,
        r#"{"type":"term","data":5}"#,
        r#"{"type":"term","data":null}"#,
        r#"{"type":"snapshot","screen":"","cols":80.5}"#,
        r#"{"type":"hello","ts":"x"}"#,
        r#"{"type":"identity","version":"x"}"#,
        r#"{"type":"status","ts":"x"}"#,
        r#"{"type":"presence_update","user_id":5}"#,
        r#"{"type":"presence_sync","users":5}"#,
        r#"{"type":"link_patterns","patterns":[{"pattern":"p","action":"cmd","bogus":1}]}"#,
    ] {
        assert!(decode_frame(bad.as_bytes()).is_err(), "{bad}");
    }
    let nested = "[".repeat(100_000);
    assert!(decode_frame(format!("{{\"type\":\"status\",\"a\":{nested}").as_bytes()).is_err());
}

#[test]
fn invalid_utf8_is_replaced() {
    let AnyFrame::Term(frame) = decode_frame(b"{\"type\":\"term\",\"data\":\"a\xff\"}").unwrap()
    else {
        panic!("wrong frame")
    };
    assert_eq!(frame.data, "a\u{fffd}");
}

#[test]
fn encode_validates_the_type_literal() {
    for kind in ["input", ""] {
        let frame = TermFrame {
            r#type: kind.to_owned(),
            ..TermFrame::default()
        };
        assert!(matches!(
            encode_frame(&frame),
            Err(FrameError::TypeMismatch { .. })
        ));
    }
    assert_eq!(
        encode_frame(&PingFrame::default()).unwrap(),
        r#"{"type":"ping"}"#
    );
}

#[test]
fn required_zero_values_serialise() {
    assert_eq!(
        encode_frame(&HijackStateFrame::default()).unwrap(),
        r#"{"type":"hijack_state","hijacked":false}"#
    );
    assert_eq!(
        encode_frame(&HeartbeatAckFrame::default()).unwrap(),
        r#"{"type":"heartbeat_ack","lease_expires_at":0.0}"#
    );
    assert_eq!(
        encode_frame(&TermFrame::default()).unwrap(),
        r#"{"type":"term","data":""}"#
    );
}

#[test]
fn non_finite_numbers_are_refused() {
    let frame = make_heartbeat_ack_frame(f64::NAN, Some(1.0));
    assert!(matches!(
        encode_frame(&frame),
        Err(FrameError::NotFinite {
            field: "lease_expires_at",
            ..
        })
    ));
    // Debug stays usable on a frame that cannot be encoded.
    assert_eq!(format!("{frame:?}"), "HeartbeatAckFrame { .. }");
    assert!(encode_frame(&make_pong_frame(Some(f64::INFINITY))).is_err());
}

#[test]
fn debug_redacts_secrets() {
    for sample in [
        json!({"type": "session_token", "token": "hunter2"}),
        json!({"type": "resume", "token": "hunter2"}),
        json!({"type": "hijack_request", "token": "hunter2"}),
        json!({"type": "hello", "resume_token": "hunter2"}),
        json!({"type": "identity", "subject": "u", "signature": "hunter2"}),
    ] {
        let shown = format!("{:?}", decode(&sample).unwrap());
        assert!(
            shown.contains("<redacted>") && !shown.contains("hunter2"),
            "{shown}"
        );
    }
}

#[test]
fn identity_defaults() {
    let decoded = decode(&json!({"type": "identity", "subject": "user:bob"})).unwrap();
    assert_eq!(decoded, new_identity_frame("user:bob").into());
    assert_eq!(
        encode_again(&decoded),
        json!({"type": "identity", "version": 1, "subject": "user:bob", "fingerprint": "", "transport": "ssh"})
    );
}

#[test]
fn modelled_fields_win_over_extras() {
    let mut frame = StatusFrame {
        ts: Some(1.5),
        ..StatusFrame::default()
    };
    frame.extra.insert("ts".to_owned(), json!("shadow"));
    frame.extra.insert("type".to_owned(), json!(5));
    assert_eq!(
        encode_frame(&frame).unwrap(),
        r#"{"type":"status","ts":1.5}"#
    );
}

#[test]
fn frames_embed_in_serde_types() {
    let frame = make_error_frame("boom");
    let value = serde_json::to_value(&frame).unwrap();
    assert_eq!(value, json!({"type": "error", "message": "boom"}));
    assert_eq!(serde_json::from_value::<ErrorFrame>(value).unwrap(), frame);
}

#[test]
fn an_omitted_timestamp_is_stamped() {
    let snapshot = make_snapshot_frame(SnapshotParams::default());
    let status = coerce_worker_status_frame(Payload::new());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    for ts in [
        make_pong_frame(None).ts,
        make_heartbeat_ack_frame(1.0, None).ts,
        make_worker_connected_frame("w", None).ts,
        make_worker_disconnected_frame("w", None).ts,
        make_term_frame("d", None).ts,
        make_analysis_frame("f", None, None).ts,
        snapshot.ts,
        status.ts,
    ] {
        assert!((now - ts.unwrap()).abs() < 60.0);
    }
    assert_eq!(make_pong_frame(Some(0.0)).ts, Some(0.0));
}

#[test]
fn snapshot_builder_fills_every_argument() {
    let frame = make_snapshot_frame(SnapshotParams {
        screen: "s".to_owned(),
        cursor: BTreeMap::from([("x".to_owned(), 1), ("y".to_owned(), 2)]),
        cols: 80,
        rows: 25,
        screen_hash: "h".to_owned(),
        cursor_at_end: true,
        has_trailing_space: false,
        prompt_detected: json!({"prompt_id": "shell"}).as_object().cloned(),
        ts: Some(9.5),
        raw_tail: Some("tail".to_owned()),
    });
    assert_eq!(
        encode_again(&frame.into()),
        json!({
            "type": "snapshot", "screen": "s", "cursor": {"x": 1, "y": 2}, "cols": 80, "rows": 25,
            "screen_hash": "h", "cursor_at_end": true, "has_trailing_space": false,
            "prompt_detected": {"prompt_id": "shell"}, "raw_tail": "tail", "ts": 9.5,
        })
    );
}

#[test]
fn coerce_worker_status() {
    let coerce = |payload: Value| coerce_worker_status_frame(payload.as_object().unwrap().clone());
    let frame = coerce(json!({"cpu": 12.5, "ts": 6.5}));
    assert_eq!(
        (frame.ts, frame.extra["cpu"].clone()),
        (Some(6.5), json!(12.5))
    );
    assert_eq!(coerce(json!({"ts": 7})).ts, Some(7.0));
    assert_eq!(coerce(json!({"type": "custom"})).r#type, "custom");
    // Anything unusable is kept in extra rather than dropped.
    let odd = coerce(json!({"type": 5, "ts": "weird"}));
    assert_eq!((odd.r#type.as_str(), odd.ts), ("status", None));
    assert_eq!(Value::Object(odd.extra), json!({"type": 5, "ts": "weird"}));
}

/// A payload of some known type: a sample with arbitrary fields overlaid.
fn mutated_sample() -> impl Strategy<Value = Payload> {
    let base = prop::sample::select(samples());
    (
        base,
        prop::option::of(strategies::json()),
        any::<prop::sample::Index>(),
    )
        .prop_map(|(sample, noise, at)| {
            let mut payload = sample.as_object().unwrap().clone();
            let key = payload.keys().nth(at.index(payload.len())).unwrap().clone();
            if let Some(noise) = noise {
                payload.insert(key, noise);
            }
            payload
        })
}

proptest! {
    /// Whatever decodes re-encodes to something that decodes to the same.
    #[test]
    fn decode_encode_is_a_fixed_point(payload in mutated_sample()) {
        if let Ok(frame) = AnyFrame::from_payload(payload) {
            let encoded = encode_frame(frame.as_frame()).unwrap();
            let again = decode_frame(encoded.as_bytes()).unwrap();
            prop_assert_eq!(encode_frame(again.as_frame()).unwrap(), encoded);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(raw in prop::collection::vec(any::<u8>(), 0..128)) {
        let _ = decode_frame(&raw);
    }

    #[test]
    fn hello_preserves_capability_flags(mcp: bool, vnc: bool) {
        let sample = json!({"type": "hello", "mcp_supported": mcp, "vnc_supported": vnc});
        prop_assert_eq!(encode_again(&decode(&sample).unwrap()), sample);
    }

    #[test]
    fn worker_status_keeps_every_field(payload in strategies::object()) {
        let frame = coerce_worker_status_frame(payload.clone());
        let out = frame.to_payload().unwrap();
        for (key, value) in payload.iter().filter(|(key, _)| !matches!(key.as_str(), "type" | "ts")) {
            prop_assert_eq!(&out[key], value);
        }
    }
}
