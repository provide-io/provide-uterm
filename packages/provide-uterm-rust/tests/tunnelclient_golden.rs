// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython` corpora of the tunnel client, shared with the Go and TypeScript
//! ports and read in place.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use provide_uterm::tunnelclient::*;
use serde_json::{json, Map, Value};

macro_rules! ts {
    ($name:literal) => {
        include_str!(concat!("../../provide-uterm-ts/testdata/", $name))
    };
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("golden json")
}

fn array(value: &Value) -> &[Value] {
    value.as_array().expect("array")
}

fn string(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn number<T: TryFrom<u64>>(value: &Value) -> T {
    T::try_from(value.as_u64().expect("number"))
        .ok()
        .expect("in range")
}

fn b64(value: &Value) -> Vec<u8> {
    STANDARD.decode(string(value)).expect("base64")
}

/// A latin-1 string from the TypeScript corpus as bytes.
fn latin1(value: &Value) -> Vec<u8> {
    string(value)
        .chars()
        .map(|c| u8::try_from(c).expect("latin-1"))
        .collect()
}

#[test]
fn go_frames_and_controls() {
    let golden = parse(include_str!(
        "../../provide-uterm-go/tunnelclient/testdata/frames_golden.json"
    ));
    let frames = array(&golden["frames"]);
    assert!(!frames.is_empty());
    for case in frames {
        let (channel, flags): (u8, u8) = (number(&case["channel"]), number(&case["flags"]));
        let payload = b64(&case["payload_b64"]);
        let wire = b64(&case["frame_b64"]);
        assert_eq!(encode_frame(channel, &payload, flags), wire, "{case}");
        let frame = decode_frame(&wire).expect("decode");
        assert_eq!(
            frame,
            Frame {
                channel,
                flags,
                payload
            }
        );
        assert_eq!(
            encode_frame(frame.channel, &frame.payload, frame.flags),
            wire
        );
    }
    let controls = array(&golden["controls"]);
    assert!(!controls.is_empty());
    for case in controls {
        let got = match string(&case["kind"]) {
            "open_terminal" => open_terminal_frame(number(&case["cols"]), number(&case["rows"])),
            "resize" => resize_frame(number(&case["cols"]), number(&case["rows"])),
            "open_tcp" => open_tcp_frame(number(&case["port"])),
            "open_http" => open_http_frame(number(&case["port"])),
            other => panic!("unknown control kind {other}"),
        };
        assert_eq!(got, b64(&case["frame_b64"]), "{case}");
        // The same message through the general encoder gives the same bytes.
        let msg = decode_control(got.get(2..).expect("payload")).expect("control");
        assert_eq!(encode_control(&msg).expect("encode"), got);
    }
}

#[test]
fn typescript_client_corpus() {
    let golden = parse(ts!("tunnelclient_golden.json"));
    let frames = &golden["frames"];
    let expected: [(&str, Vec<u8>); 8] = [
        ("open", open_terminal_frame(80, 25)),
        ("open_other_size", open_terminal_frame(132, 43)),
        ("resize", resize_frame(100, 30)),
        ("data", encode_frame(CHANNEL_DATA, b"hello", FLAG_DATA)),
        (
            "data_other_channel",
            encode_frame(CHANNEL_TCP, b"hello", FLAG_DATA),
        ),
        ("data_empty", encode_frame(CHANNEL_DATA, b"", FLAG_DATA)),
        ("eof", encode_frame(CHANNEL_DATA, b"", FLAG_EOF)),
        (
            "eof_other_channel",
            encode_frame(CHANNEL_HTTP, b"", FLAG_EOF),
        ),
    ];
    assert_eq!(frames.as_object().map(Map::len), Some(expected.len()));
    for (name, got) in expected {
        assert_eq!(got, latin1(&frames[name]), "{name}");
    }
    assert_eq!(golden["backoff_schedule"], json!(BACKOFF_SCHEDULE));
    let client = Client::new("ws://127.0.0.1:1", "a-token").expect("client");
    let delays = array(&golden["delays"]);
    assert_eq!(delays.len(), 9);
    for case in delays {
        let delay = client.backoff_delay(number(&case["attempt"]));
        assert_eq!(Some(delay.as_secs()), case["delay"].as_u64(), "{case}");
    }
}

#[test]
fn http_proxy_corpus() {
    let golden = parse(ts!("httpproxy_golden.json"));
    assert_eq!(golden["body_max_bytes"], json!(BODY_MAX_BYTES));
    for prefix in array(&golden["binary_types"]) {
        assert!(is_binary_content_type(string(prefix)), "{prefix}");
    }
    let bodies = array(&golden["bodies"]);
    assert_eq!(bodies.len(), 25);
    for case in bodies {
        let name = string(&case["name"]);
        let size: usize = number(&case["size"]);
        let body = corpus_body(name, size);
        let got = encode_body(&body, string(&case["content_type"]));
        assert_eq!(Value::Object(got), case["encoded"], "{name}");
    }
    let logs = array(&golden["logs"]);
    assert_eq!(logs.len(), 22);
    for case in logs {
        let line = format_log_line(
            string(&case["method"]),
            string(&case["url"]),
            case["status"].as_u64().and_then(|s| u16::try_from(s).ok()),
            case["duration_ms"].as_f64(),
            number(&case["body_size"]),
        );
        assert_eq!(line, string(&case["line"]), "{case}");
    }
}

/// The body bytes the generator used: taken from its `body_b64` when the case
/// inlines it, else any bytes of the recorded size.
fn corpus_body(name: &str, size: usize) -> Vec<u8> {
    let golden = parse(ts!("httpproxy_golden.json"));
    let inline = array(&golden["bodies"])
        .iter()
        .find(|c| string(&c["name"]) == name)
        .and_then(|c| c["encoded"].get("body_b64"));
    inline.map_or_else(|| vec![b'x'; size], b64)
}

fn decision_json(decision: &Decision) -> Value {
    json!({
        "action": decision.action.name(),
        "headers": decision.headers,
        "body": decision.body.as_ref().map(|b| STANDARD.encode(b)),
    })
}

fn message(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[test]
fn intercept_parsing_and_gates() {
    let golden = parse(ts!("intercept_golden.json"));
    let mut denylist = DENYLISTED_HEADERS;
    denylist.sort_unstable();
    assert_eq!(golden["denylist"], json!(denylist));
    let parsed = array(&golden["parsed"]);
    assert_eq!(parsed.len(), 27);
    for case in parsed {
        let decision = parse_action_message(&message(case["message"].clone()));
        assert_eq!(decision_json(&decision), case["decision"], "{case}");
    }
    let gates = array(&golden["gates"]);
    assert_eq!(gates.len(), 6);
    for case in gates {
        let given = &case["given"];
        let gate = InterceptGate::new(
            given["timeout_s"].as_f64().expect("timeout"),
            string(&given["timeout_action"]),
        );
        let got = json!({
            "name": case["name"],
            "given": given,
            "enabled": gate.enabled(),
            "inspect_enabled": gate.inspect_enabled(),
            "timeout_s": gate.timeout_s(),
            "timeout_action": gate.timeout_action().name(),
            "pending_count": gate.pending_count(),
        });
        assert_eq!(&got, case);
    }
}

#[tokio::test(start_paused = true)]
async fn intercept_flows() {
    let golden = parse(ts!("intercept_golden.json"));
    let drop_it = || parse_action_message(&message(json!({"action": "drop"})));
    let flows = array(&golden["flows"]);
    assert_eq!(flows.len(), 6);
    for case in flows {
        let name = string(&case["name"]);
        let gate = match name {
            "nothing arriving before the timeout" => InterceptGate::new(1.0, "drop"),
            _ => InterceptGate::new(5.0, "forward"),
        };
        let (pending, resolved, decision) = match name {
            "a decision arriving" => {
                let waiting = gate.register("r1");
                let pending = gate.pending_count();
                let resolved = gate.resolve("r1", drop_it());
                (pending, resolved, Some(waiting.wait().await))
            }
            "a decision nobody was waiting for" => (0, gate.resolve("r-unknown", drop_it()), None),
            "a second decision for the same request" => {
                let waiting = gate.register("r1");
                let first = gate.resolve("r1", drop_it());
                let second = gate.resolve("r1", Decision::from(Action::Forward));
                (1, first && !second, Some(waiting.wait().await))
            }
            "nothing arriving before the timeout" => {
                (1, false, Some(gate.await_decision("r1").await))
            }
            "everything released at once" => {
                let waits: Vec<_> = (0..3).map(|i| gate.register(&format!("r{i}"))).collect();
                let released = gate.cancel_all(Action::Drop);
                let first = waits.into_iter().next().expect("waiter");
                (3, released == 3, Some(first.wait().await))
            }
            "releasing nothing" => (0, gate.cancel_all(Action::Forward) == 0, None),
            other => panic!("unknown flow {other}"),
        };
        let got = json!({
            "name": name,
            "pending_while_waiting": pending,
            "resolved": resolved,
            "decision": decision.as_ref().map(decision_json),
            "pending_after": gate.pending_count(),
        });
        assert_eq!(&got, case);
    }
}
