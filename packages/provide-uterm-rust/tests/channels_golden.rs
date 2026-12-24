// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` channel-negotiation corpus recorded for the
//! `TypeScript` port.

#![cfg(test)]

use provide_uterm::channels::{parse_channel_hello, ChannelMap, Hello, Negotiated};
use serde_json::{json, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/channels_golden.json"
);

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn channels(value: &Value) -> ChannelMap {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn negotiate() {
    let golden = golden();
    let cases = list(&golden["negotiate"]);
    assert_eq!(cases.len(), 10);
    for case in cases {
        let mut n = Negotiated::new(channels(&case["supported"]), None).unwrap();
        let hello = Hello {
            channels: channels(&case["requested"]),
        };
        let ack = n.handle_hello(&hello, None).unwrap();
        assert_eq!(Value::Object(ack), case["ack"], "{}", case["name"]);
        assert_eq!(json!(n.granted()), case["granted"]);
        assert_eq!(json!(n.export_grants()), case["exported"]);
    }
}

#[test]
fn parse() {
    let golden = golden();
    let cases = list(&golden["parse"]);
    assert_eq!(cases.len(), 12);
    for case in cases {
        let got = parse_channel_hello(case["raw"].as_str().unwrap());
        assert_eq!(
            json!(got.map(|h| h.channels)),
            case["channels"],
            "{}",
            case["name"]
        );
    }
}

#[test]
fn ack_fields() {
    let golden = golden();
    let cases = list(&golden["ack_fields"]);
    assert_eq!(cases.len(), 6);
    for case in cases {
        let term = channels(&json!({"term": 1}));
        let mut n = Negotiated::new(term.clone(), None).unwrap();
        match n.handle_hello(&Hello { channels: term }, case["extra"].as_object()) {
            Ok(ack) => assert_eq!(Value::Object(ack), case["ack"]),
            Err(err) => assert_eq!(err.to_string(), case["error"]),
        }
    }
}

#[test]
fn sequence() {
    let golden = golden();
    let sequence = &golden["sequence"];
    let supported = channels(&json!({"term": 1, "gui": 1}));
    let mut n = Negotiated::new(supported.clone(), Some("term")).unwrap();
    let replay = |n: &mut Negotiated, steps: &Value| {
        for step in list(steps) {
            assert_eq!(
                n.next_seq(step["channel"].as_str()).unwrap(),
                step["seq"],
                "{step}"
            );
        }
    };
    replay(&mut n, &sequence["steps"]);
    n.restore_grants(&json!(supported)).unwrap();
    assert_eq!(json!(n.granted()), sequence["restored_granted"]);
    replay(&mut n, &sequence["steps_after_restore"]);
}
