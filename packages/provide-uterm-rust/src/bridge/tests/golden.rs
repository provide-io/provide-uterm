// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` corpora of the worker link, and holds the properties
//! of what reads untrusted JSON.

use proptest::prelude::*;
use serde_json::{json, Value};

use super::hub::object;
use crate::bridge::coerce::{safe_int, snapshot_frame, truthy};
use crate::bridge::link::{encode, PERMANENT_STATUSES};
use crate::bridge::worker_link::{to_ws_url, Outbound, RECONNECT_BACKOFF};
use crate::controlchannel::{is_control_frame, Chunk, Decoder};
use crate::pycompat::{loads, strategies};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/worker_link_golden.json"
);

fn golden(section: &str) -> Value {
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap();
    corpus[section].clone()
}

fn cases(section: &str, count: usize) -> Vec<Value> {
    let cases = golden(section).as_array().unwrap().clone();
    assert_eq!(cases.len(), count);
    cases
}

#[test]
fn the_reconnect_ladder_and_permanent_statuses_match_the_reference() {
    let seconds: Vec<u64> = RECONNECT_BACKOFF
        .iter()
        .map(std::time::Duration::as_secs)
        .collect();
    assert_eq!(json!(seconds), golden("reconnect_backoff"));
    assert_eq!(json!(PERMANENT_STATUSES), golden("permanent_statuses"));
}

#[test]
fn urls_match_the_reference() {
    for case in cases("urls", 14) {
        let text = |key: &str| case[key].as_str().unwrap().to_owned();
        assert_eq!(to_ws_url(&text("manager_url"), &text("path")), text("url"));
    }
}

#[test]
fn frames_match_the_reference() {
    for case in cases("frames", 6) {
        let message = object(case["message"].clone());
        let message = if message.get("type") == Some(&"term".into()) {
            let data = message.get("data").and_then(Value::as_str);
            Outbound::Term(data.unwrap_or_default().to_owned())
        } else {
            Outbound::Control(message)
        };
        assert_eq!(
            encode(&message).unwrap(),
            case["encoded"],
            "{}",
            case["name"]
        );
    }
}

#[test]
fn integers_match_the_reference() {
    let mut typed = 0;
    for case in cases("safe_ints", 31) {
        // A fractional default is not one this signature can be given.
        let Some(default) = case["default"].as_i64() else {
            continue;
        };
        typed += 1;
        let got = safe_int(case.get("value"), default, case["min_val"].as_i64());
        // Python's integers have no limit; these stop at the largest.
        let want = case["result"].as_i64().unwrap_or(i64::MAX);
        assert_eq!(got, want, "{}", case["name"]);
    }
    assert_eq!(typed, 29);
}

#[test]
fn integers_the_corpus_does_not_reach() {
    let int = |text: &str| safe_int(Some(&loads(text).unwrap()), -7, None);
    // CPython raises OverflowError on infinity, out of `_safe_int`.
    assert_eq!(int("1e999"), -7);
    assert_eq!(int("99999999999999999999"), i64::MAX);
    assert_eq!(int("-99999999999999999999"), i64::MIN);
    assert_eq!(int("\"-9223372036854775808\""), i64::MIN);
    assert_eq!(int("\"99999999999999999999\""), i64::MAX);
    assert_eq!(int("\"\\u001c 12 \\u001f\""), 12);
    assert_eq!(int("\"\\u0661\\u0662\""), 12);
    for refused in [
        "\"\"", "\"+\"", "\"1__0\"", "\"_1\"", "\"1_\"", "\"--1\"", "\"- 1\"", "\"0x1\"",
    ] {
        assert_eq!(int(refused), -7, "{refused}");
    }
}

/// Every case of the Go `TestTruthy`.
#[test]
fn truth_is_pythons() {
    for value in [
        json!(null),
        json!(false),
        json!(0),
        json!(0.0),
        json!(""),
        json!([]),
        json!({}),
    ] {
        assert!(!truthy(&value), "{value}");
    }
    for value in [
        json!(true),
        json!(1),
        json!(-0.5),
        json!("0"),
        json!([0]),
        json!({"a": 0}),
    ] {
        assert!(truthy(&value), "{value}");
    }
}

#[test]
fn a_snapshot_fills_in_what_the_state_lacks() {
    let empty = snapshot_frame(&object(json!({})), 1.5);
    let defaults = json!({
        "type": "snapshot", "screen": "", "cursor": {"x": 0, "y": 0}, "cols": 80, "rows": 25,
        "screen_hash": "", "cursor_at_end": true, "has_trailing_space": false,
        "prompt_detected": null, "ts": 1.5,
    });
    assert_eq!(serde_json::to_string(&empty).unwrap(), defaults.to_string());
    let state = json!({
        "screen": "$ ", "cursor": {"x": 2, "y": 1}, "cols": 132, "rows": 0, "screen_hash": "h",
        "cursor_at_end": 0, "has_trailing_space": 1, "prompt_detected": {"id": "p"},
    });
    let full = Value::from(snapshot_frame(&object(state), 1.5));
    let want = json!({
        "type": "snapshot", "screen": "$ ", "cursor": {"x": 2, "y": 1}, "cols": 132, "rows": 25,
        "screen_hash": "h", "cursor_at_end": false, "has_trailing_space": true,
        "prompt_detected": {"id": "p"}, "ts": 1.5,
    });
    assert_eq!(full, want);
}

#[test]
fn a_control_frame_the_hub_would_refuse_is_not_encoded() {
    let of = |n: usize| Outbound::Control(object(json!({ "x": "y".repeat(n) })));
    let overhead = json!({ "x": "" }).to_string().len();
    let limit = 1024 * 1024 - overhead;
    assert!(encode(&of(limit)).is_some_and(|frame| is_control_frame(&frame)));
    assert_eq!(encode(&of(limit + 1)), None);
}

proptest! {
    #[test]
    fn integers_honour_their_floor(value in strategies::json(), floor in -5i64..5) {
        let got = safe_int(Some(&value), 80, Some(floor));
        prop_assert!(got >= floor);
    }

    #[test]
    fn integers_round_trip_however_spelled(n in any::<i64>()) {
        prop_assert_eq!(safe_int(Some(&json!(n)), 0, None), n);
        prop_assert_eq!(safe_int(Some(&json!(format!("  {n}\n"))), 0, None), n);
    }

    #[test]
    fn any_state_makes_a_snapshot_the_hub_can_decode(state in strategies::object()) {
        let frame = snapshot_frame(&state, 1.0);
        let encoded = encode(&Outbound::Control(frame.clone())).unwrap();
        let chunks = Decoder::default().feed(&encoded).unwrap();
        prop_assert_eq!(chunks, vec![Chunk::Control(frame)]);
    }
}
