// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::controlchannel::encode_control_frame;
use crate::pycompat::strategies;

fn channels(entries: &[(&str, i64)]) -> ChannelMap {
    entries.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

fn hello(entries: &[(&str, i64)]) -> Hello {
    Hello {
        channels: channels(entries),
    }
}

fn negotiated(entries: &[(&str, i64)], default: Option<&str>) -> Negotiated {
    Negotiated::new(channels(entries), default).unwrap()
}

fn frame(payload: &Value) -> String {
    encode_control_frame(payload.as_object().unwrap())
}

#[test]
fn constructor_validation() {
    let err = |entries, default| Negotiated::new(channels(entries), default).unwrap_err();
    assert_eq!(err(&[], None), ChannelError::NoSupportedChannels);
    assert_eq!(err(&[("", 1)], None), ChannelError::EmptyName);
    assert_eq!(
        err(&[("a", 1)], Some("missing")).to_string(),
        "default channel is not supported: 'missing'"
    );
}

#[test]
fn hello_grants_minimum_versions() {
    let mut n = negotiated(&[("term", 3), ("inspect", 1), ("zero", 4)], Some("term"));
    let ack = n
        .handle_hello(
            &hello(&[("term", 5), ("inspect", 1), ("unknown", 2), ("zero", 0)]),
            None,
        )
        .unwrap();
    assert_eq!(
        Value::Object(ack),
        json!({"type": "hello_ack", "channels": {"term": 3, "inspect": 1}})
    );
    assert_eq!(n.is_negotiated(None), Ok(true));
    assert_eq!(n.is_negotiated(Some("unknown")), Ok(false));
}

#[test]
fn ack_fields_and_reserved_names() {
    let mut n = negotiated(&[("term", 1)], None);
    let mut ack = |fields: Value| n.handle_hello(&hello(&[("term", 1)]), fields.as_object());
    assert_eq!(
        ack(json!({"role": "operator"})).unwrap()["role"],
        "operator"
    );
    for (fields, reserved) in [
        (json!({"type": 1}), "type"),
        (json!({"channels": 1}), "channels"),
        (json!({"type": 1, "channels": 2}), "channels"),
    ] {
        assert_eq!(
            ack(fields).unwrap_err().to_string(),
            format!("reserved hello_ack field: {reserved}")
        );
    }
}

#[test]
fn sequence_numbers_are_per_channel() {
    let mut n = negotiated(&[("a", 1), ("b", 1)], Some("a"));
    for want in 1..=3 {
        assert_eq!(n.next_seq(None), Ok(want));
    }
    assert_eq!(n.next_seq(Some("b")), Ok(1));
}

#[test]
fn a_channel_is_required_without_a_default() {
    let mut n = negotiated(&[("a", 1)], None);
    assert_eq!(n.next_seq(None), Err(ChannelError::ChannelRequired));
    assert_eq!(n.is_negotiated(None), Err(ChannelError::ChannelRequired));
}

#[test]
fn grants_export_and_restore() {
    let mut n = negotiated(&[("term", 2)], Some("term"));
    n.handle_hello(&hello(&[("term", 2)]), None).unwrap();
    n.next_seq(None).unwrap();
    let grants = json!(n.export_grants());
    let mut restored = negotiated(&[("term", 2)], Some("term"));
    restored.next_seq(None).unwrap();
    restored.restore_grants(&grants).unwrap();
    assert_eq!(restored.granted(), &channels(&[("term", 2)]));
    assert_eq!(restored.next_seq(None), Ok(1));
}

#[test]
fn restore_rejects_bad_values() {
    let mut n = negotiated(&[("term", 2)], Some("term"));
    for (grants, want) in [
        (Value::Null, ChannelError::NotAMapping),
        (json!({"term": true}), ChannelError::VersionNotInteger),
        (json!({"term": "1"}), ChannelError::VersionNotInteger),
        (json!({"term": 1.5}), ChannelError::VersionNotInteger),
        (json!({"term": 1.0}), ChannelError::VersionNotInteger),
        (json!({"": 1}), ChannelError::EmptyName),
    ] {
        assert_eq!(n.restore_grants(&grants), Err(want), "{grants}");
    }
    n.restore_grants(&json!({"term": 2})).unwrap();
}

#[test]
fn parses_a_channel_hello() {
    let raw = frame(&json!({"type": "hello", "channels": {"term": 1}}));
    assert_eq!(parse_channel_hello(&raw), Some(hello(&[("term", 1)])));
}

#[test]
fn rejects_what_is_not_a_channel_hello() {
    let cases = [
        String::new(),
        "not a frame".to_owned(),
        "\u{10}\u{2}0000000a:{not json}".to_owned(),
        frame(&json!({"type": "term", "data": "x"})),
        frame(&json!({"type": "hello"})),
        frame(&json!({"type": "hello", "channels": "nope"})),
        frame(&json!({"type": "hello", "channels": {"term": true}})),
        frame(&json!({"type": "hello", "channels": {"term": 1.5}})),
    ];
    for raw in cases {
        assert_eq!(parse_channel_hello(&raw), None, "{raw}");
    }
    assert!(decode_frames("data\u{10}\u{2}00").is_err());
}

#[test]
fn sequence_numbers_saturate() {
    let mut n = negotiated(&[("a", 1)], Some("a"));
    n.seq.insert("a".to_owned(), i64::MAX);
    assert_eq!(n.next_seq(None), Ok(i64::MAX));
}

fn channel_map() -> impl Strategy<Value = ChannelMap> {
    prop::collection::btree_map("[a-d]{1,2}", any::<i64>(), 1..6)
}

proptest! {
    /// Nothing is granted beyond what both sides offered.
    #[test]
    fn grants_are_bounded(supported in channel_map(), requested in channel_map()) {
        let mut n = Negotiated::new(supported.clone(), None).unwrap();
        n.handle_hello(&Hello { channels: requested.clone() }, None).unwrap();
        for (name, version) in n.granted() {
            prop_assert!(requested[name] > 0);
            prop_assert_eq!(*version, supported[name].min(requested[name]));
        }
    }

    #[test]
    fn a_framed_hello_round_trips(channels in channel_map()) {
        let raw = frame(&json!({"type": "hello", "channels": channels.clone()}));
        prop_assert_eq!(parse_channel_hello(&raw), Some(Hello { channels }));
    }

    #[test]
    fn hostile_input_never_panics(raw in strategies::text(), channels in strategies::json()) {
        let _ = parse_channel_hello(&raw);
        let _ = parse_channel_hello(&frame(&json!({"type": "hello", "channels": channels.clone()})));
        let _ = negotiated(&[("a", 1)], None).restore_grants(&channels);
    }
}
