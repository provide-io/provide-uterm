// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays frames recorded from the Python builders.
//!
//! Comparison is on canonical JSON bytes, so key order is ignored but `1`
//! and `1.0` differ. Python emits explicit nulls for some unset optionals
//! where this port omits the key; those are stripped from the golden, and
//! listed so the deviation stays visible.

#![cfg(test)]

use std::collections::BTreeMap;

use provide_uterm::frames::*;
use provide_uterm::pycompat::{dumps, loads, DumpsOptions};
use serde_json::{json, Value};

const GO_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/frames/testdata/python_golden.json"
);
const TS_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/frames_golden.json"
);

fn read(path: &str) -> Value {
    loads(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn opt_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn obj(value: &Value) -> Payload {
    value.as_object().unwrap().clone()
}

fn canonical(value: &Value) -> String {
    dumps(value, &DumpsOptions::CANONICAL)
}

/// Removes top-level nulls, returning their sorted names.
fn strip_nulls(value: &Value) -> (Value, Vec<String>) {
    let (nulls, kept): (Vec<_>, Vec<_>) = obj(value).into_iter().partition(|(_, v)| v.is_null());
    let mut names: Vec<String> = nulls.into_iter().map(|(k, _)| k).collect();
    names.sort_unstable();
    (Value::Object(kept.into_iter().collect()), names)
}

fn snapshot_params(kwargs: &Value) -> SnapshotParams {
    SnapshotParams {
        screen: text(&kwargs["screen"]),
        cursor: serde_json::from_value(kwargs["cursor"].clone()).unwrap(),
        cols: kwargs["cols"].as_i64().unwrap(),
        rows: kwargs["rows"].as_i64().unwrap(),
        screen_hash: text(&kwargs["screen_hash"]),
        cursor_at_end: kwargs["cursor_at_end"].as_bool().unwrap(),
        has_trailing_space: kwargs["has_trailing_space"].as_bool().unwrap(),
        prompt_detected: kwargs["prompt_detected"].as_object().cloned(),
        ts: kwargs["ts"].as_f64(),
        raw_tail: kwargs.get("raw_tail").and_then(opt_text),
    }
}

fn golden_frames() -> Vec<(&'static str, AnyFrame)> {
    let hello = HelloFrame {
        worker_id: Some("w1".to_owned()),
        can_hijack: Some(true),
        hijacked: Some(false),
        worker_online: Some(true),
        input_mode: Some("raw".to_owned()),
        protocol: Some(BTreeMap::from(
            [("selected", 2), ("server_min", 1), ("server_max", 2)].map(|(k, v)| (k.to_owned(), v)),
        )),
        ..make_hello_frame_with_defaults()
    };
    let identity_full = IdentityFrame {
        claims: json!({"role": "admin", "n": 3}).as_object().cloned(),
        fingerprint: "SHA256:fp".to_owned(),
        transport: "ws".to_owned(),
        ..new_identity_frame("user:alice")
    };
    let snapshot_minimal = json!({
        "screen": "line1\nline2", "cursor": {"x": 1, "y": 2}, "cols": 80, "rows": 25, "screen_hash": "abc123",
        "cursor_at_end": true, "has_trailing_space": false, "prompt_detected": null, "ts": 9.5,
    });
    let snapshot_full = json!({
        "screen": "s", "cursor": {"x": 0, "y": 0}, "cols": 132, "rows": 43, "screen_hash": "h",
        "cursor_at_end": false, "has_trailing_space": true,
        "prompt_detected": {"prompt_id": "shell", "confidence": 0.75}, "ts": 10.5, "raw_tail": "tail\u{1b}[1m",
    });
    let session_token = |token: &str, player_id| SessionTokenFrame {
        token: token.to_owned(),
        player_id,
        ..SessionTokenFrame::default()
    };
    let link_patterns = LinkPatternsFrame {
        patterns: vec![
            LinkPatternEntry {
                pattern: r"foo(\d+)".to_owned(),
                action: "cmd".to_owned(),
                id: Some("p1".to_owned()),
                group: Some(json!(1)),
                payload: Some(json!("run {1}")),
                ..LinkPatternEntry::default()
            },
            LinkPatternEntry {
                pattern: r"https?://\S+".to_owned(),
                action: "url".to_owned(),
                flags: Some("i".to_owned()),
                hover: Some("open".to_owned()),
                line_contains: Some("http".to_owned()),
                class: Some("link".to_owned()),
                ..LinkPatternEntry::default()
            },
        ],
        ..LinkPatternsFrame::default()
    };
    vec![
        ("error", make_error_frame("boom").into()),
        ("pong", make_pong_frame(Some(123.5)).into()),
        (
            "heartbeat_ack",
            make_heartbeat_ack_frame(456.25, Some(123.5)).into(),
        ),
        (
            "worker_connected",
            make_worker_connected_frame("w1", Some(1.5)).into(),
        ),
        (
            "worker_disconnected",
            make_worker_disconnected_frame("w1", Some(2.5)).into(),
        ),
        ("term", make_term_frame("hi\u{1b}[0mé", Some(3.5)).into()),
        (
            "snapshot_minimal",
            make_snapshot_frame(snapshot_params(&snapshot_minimal)).into(),
        ),
        (
            "snapshot_full",
            make_snapshot_frame(snapshot_params(&snapshot_full)).into(),
        ),
        (
            "analysis_null_raw",
            make_analysis_frame("f", None, Some(4.5)).into(),
        ),
        (
            "analysis_raw",
            make_analysis_frame("f", Some(json!({"k": [1, 2]})), Some(5.5)).into(),
        ),
        (
            "hijack_state_off",
            make_hijack_state_frame(false, None, None, "raw").into(),
        ),
        (
            "hijack_state_on",
            make_hijack_state_frame(true, Some("alice".to_owned()), Some(99.5), "cooked").into(),
        ),
        ("hello", hello.into()),
        (
            "status",
            coerce_worker_status_frame(obj(&json!({"cpu": 12.5, "tag": "ok", "ts": 6.5}))).into(),
        ),
        ("identity_defaults", new_identity_frame("user:bob").into()),
        ("identity_full", identity_full.into()),
        ("session_token", session_token("tok", Some(3)).into()),
        (
            "session_token_no_player",
            session_token("tok2", None).into(),
        ),
        (
            "resume",
            ResumeFrame {
                token: "rtok".to_owned(),
                player_id: Some(7),
                ..ResumeFrame::default()
            }
            .into(),
        ),
        ("resume_ok", ResumeOkFrame::default().into()),
        (
            "resume_failed",
            ResumeFailedFrame {
                reason: Some("expired".to_owned()),
                ..ResumeFailedFrame::default()
            }
            .into(),
        ),
        ("link_patterns", link_patterns.into()),
        (
            "presence_update",
            PresenceUpdateFrame {
                user_id: Some("u1".to_owned()),
                extra: obj(&json!({"scroll_line": 5, "typing": true})),
                ..PresenceUpdateFrame::default()
            }
            .into(),
        ),
    ]
}

/// Keys Python emits as explicit null, per golden case.
fn expected_nulls(name: &str) -> &'static [&'static str] {
    match name {
        "snapshot_minimal" => &["bytes_read", "chunks_read", "prompt_detected", "raw_tail"],
        "snapshot_full" => &["bytes_read", "chunks_read"],
        "analysis_null_raw" => &["raw"],
        "hijack_state_off" => &["lease_expires_at", "owner"],
        _ => &[],
    }
}

#[test]
fn python_builders() {
    let golden = read(GO_GOLDEN);
    let frames = golden_frames();
    assert_eq!(golden.as_object().unwrap().len(), frames.len());
    for (name, frame) in frames {
        let (want, nulls) = strip_nulls(&golden[name]);
        assert_eq!(nulls, expected_nulls(name), "{name}");
        let encoded = encode_frame(frame.as_frame()).unwrap();
        assert_eq!(
            canonical(&loads(&encoded).unwrap()),
            canonical(&want),
            "{name}"
        );
    }
}

#[test]
fn python_frames_decode() {
    for (name, raw) in obj(&read(GO_GOLDEN)) {
        let frame = decode_frame(raw.to_string().as_bytes()).unwrap();
        assert_eq!(frame.as_frame().frame_type(), raw["type"], "{name}");
        let encoded = encode_frame(frame.as_frame()).unwrap();
        assert_eq!(
            canonical(&loads(&encoded).unwrap()),
            canonical(&strip_nulls(&raw).0),
            "{name}"
        );
    }
}

/// Builds the frame for one record of a `TypeScript`-corpus section.
fn typescript_frame(section: &str, case: &Value) -> AnyFrame {
    let ts = case["ts"].as_f64();
    let float = |key: &str| case[key].as_f64();
    match section {
        "error" => make_error_frame(text(&case["message"])).into(),
        "pong" => make_pong_frame(ts).into(),
        "heartbeat_ack" => make_heartbeat_ack_frame(float("lease_expires_at").unwrap(), ts).into(),
        "worker_connected" => make_worker_connected_frame(text(&case["worker_id"]), ts).into(),
        "worker_disconnected" => {
            make_worker_disconnected_frame(text(&case["worker_id"]), ts).into()
        }
        "term" => make_term_frame(text(&case["data"]), ts).into(),
        "snapshot" => make_snapshot_frame(snapshot_params(&case["kwargs"])).into(),
        "analysis" => {
            let raw = Some(case["raw"].clone()).filter(|raw| !raw.is_null());
            make_analysis_frame(text(&case["formatted"]), raw, ts).into()
        }
        "hijack_state" => make_hijack_state_frame(
            case["hijacked"].as_bool().unwrap(),
            opt_text(&case["owner"]),
            float("lease_expires_at"),
            text(&case["input_mode"]),
        )
        .into(),
        "hello" => {
            let mut payload = make_hello_frame_with_defaults().to_payload().unwrap();
            payload.extend(obj(&case["payload"]));
            AnyFrame::from_payload(payload).unwrap()
        }
        "worker_status" => {
            // The recorder pinned the clock; supply its reading.
            let mut payload = obj(&case["payload"]);
            payload
                .entry("ts")
                .or_insert_with(|| case["frame"]["ts"].clone());
            coerce_worker_status_frame(payload).into()
        }
        other => panic!("unknown section {other}"),
    }
}

#[test]
fn typescript_corpus() {
    let golden = obj(&read(TS_GOLDEN));
    let mut replayed = 0;
    for (section, cases) in golden.iter().filter(|(_, v)| v.is_array()) {
        for case in list(cases) {
            // to_payload, not encode_frame: one status record keeps a custom type.
            let got = typescript_frame(section, case)
                .as_frame()
                .to_payload()
                .unwrap();
            let (want, _) = strip_nulls(&case["frame"]);
            assert_eq!(
                canonical(&Value::Object(got)),
                canonical(&want),
                "{section}: {case}"
            );
            replayed += 1;
        }
    }
    assert_eq!(replayed, 29);
}
