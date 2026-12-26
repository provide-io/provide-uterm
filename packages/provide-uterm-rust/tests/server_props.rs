// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the id grammar, the query reader and the frame codec.

#![cfg(test)]

use proptest::prelude::*;
use provide_uterm::controlchannel::Chunk;
use provide_uterm::server::{
    encode_message, is_valid_hijack_id, is_valid_id, FrameReader, QueryParams, MAX_ID_BYTES,
};
use serde_json::{json, Map, Value};

fn payload() -> impl Strategy<Value = Map<String, Value>> {
    let value = prop_oneof![
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        any::<bool>().prop_map(Value::from),
        Just(Value::Null),
    ];
    let kind = prop_oneof![Just("term"), Just("input"), Just("snapshot"), Just("")];
    let fields = proptest::collection::btree_map("[a-z]{1,8}", value, 0..6);
    (kind, any::<String>(), fields).prop_map(|(kind, data, fields)| {
        let mut payload: Map<String, Value> = fields.into_iter().collect();
        payload.insert("type".to_owned(), kind.into());
        payload.insert("data".to_owned(), data.into());
        payload
    })
}

proptest! {
    /// An id is accepted only if it can be put in a path, a file name or a log
    /// line as it is.
    #[test]
    fn ids_hold_nothing_dangerous(id in any::<String>()) {
        if is_valid_id(&id) {
            prop_assert!(!id.is_empty() && id.len() <= MAX_ID_BYTES);
            prop_assert!(!id.contains(['/', '\\', '.', '%', '\0', '\n', '\r', ' ', ':']));
        }
        if is_valid_hijack_id(&id) {
            prop_assert!(id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
            prop_assert!(is_valid_id(&id));
        }
    }

    #[test]
    fn ordinary_ids_are_accepted(id in "[A-Za-z0-9_-]{1,200}") {
        prop_assert!(is_valid_id(&id));
        // The end of the text is the end: no trailing newline.
        let trailing = id + "\n";
        prop_assert!(!is_valid_id(&trailing));
    }

    #[test]
    fn integers_survive_the_query(value: i64) {
        prop_assume!(value != i64::MIN);
        let mut query = QueryParams::parse(&format!("n={value}"));
        prop_assert_eq!(query.int("n", 0, i64::MIN, None), value);
        prop_assert!(query.check().is_ok());
    }

    /// Whatever is sent, the answer is in range or a refusal is on record.
    #[test]
    fn query_values_stay_in_range(raw in any::<String>()) {
        let mut query = QueryParams::parse(&raw);
        let _ = query.text("n", 3);
        let mut query = QueryParams::parse(&format!("n={raw}"));
        let value = query.int("n", 9, 1, Some(500));
        prop_assert!((1..=500).contains(&value));
    }

    /// Encoded messages come back whole, however the stream is cut.
    #[test]
    fn messages_round_trip(payloads in proptest::collection::vec(payload(), 1..5), cut: usize) {
        let wire: String = payloads.iter().map(encode_message).collect();
        let characters: Vec<char> = wire.chars().collect();
        let (first, second) = characters.split_at(cut % (characters.len() + 1));
        let mut reader = FrameReader::new(1 << 20);
        let mut chunks = Vec::new();
        for part in [first, second] {
            let part: String = part.iter().collect();
            chunks.extend(reader.read(&part).unwrap());
        }
        let mut data = String::new();
        let mut frames = Vec::new();
        for chunk in chunks {
            match chunk {
                Chunk::Data(text) => data.push_str(&text),
                Chunk::Control(frame) | Chunk::Garbled(frame) => frames.push(frame),
            }
        }
        let terminal = |p: &&Map<String, Value>| p["type"] == "term" || p["type"] == "input";
        let expected: String = payloads.iter().filter(terminal)
            .filter_map(|p| p["data"].as_str()).collect();
        prop_assert_eq!(data, expected);
        let controls: Vec<_> = payloads.iter().filter(|p| !terminal(p)).cloned().collect();
        prop_assert_eq!(frames, controls);
    }

    #[test]
    fn a_reader_never_buffers_past_its_limit(parts in proptest::collection::vec(any::<String>(), 0..20)) {
        let mut reader = FrameReader::new(64);
        for part in parts {
            // Any answer is fine; growing without end or panicking is not.
            let _ = reader.read(&part);
        }
    }
}

#[test]
fn frames_over_the_limit_are_refused() {
    let message = json!({"type": "x", "data": "y".repeat(100)});
    let wire = encode_message(message.as_object().unwrap());
    assert!(FrameReader::new(64).read(&wire).is_err());
    assert!(FrameReader::new(256).read(&wire).is_ok());
}
