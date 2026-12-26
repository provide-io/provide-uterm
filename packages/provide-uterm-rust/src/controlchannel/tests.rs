// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, Mutex};

use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::pycompat::strategies;

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn encode(value: Value) -> String {
    encode_control_frame(&map(value))
}

fn frame(payload: &str) -> String {
    format!("\u{10}\u{2}{:08x}:{payload}", payload.len())
}

fn data(text: &str) -> Chunk {
    Chunk::Data(text.to_owned())
}

fn control(value: Value) -> Chunk {
    Chunk::Control(map(value))
}

fn feed_err(input: &str) -> String {
    Decoder::default().feed(input).unwrap_err().to_string()
}

fn hook() -> (ErrorHook, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&calls);
    (
        Box::new(move |code| sink.lock().unwrap().push(code.to_owned())),
        calls,
    )
}

#[test]
fn terminal_data_escapes_dle() {
    assert_eq!(encode_terminal_data("a\u{10}b"), "a\u{10}\u{10}b");
    assert_eq!(encode_terminal_data("plain"), "plain");
}

#[test]
fn control_frame_shape() {
    let encoded = encode(json!({"type": "ping"}));
    assert_eq!(encoded, "\u{10}\u{2}0000000f:{\"type\":\"ping\"}");
    assert!(is_control_frame(&encoded));
}

#[test]
fn header_counts_utf8_bytes() {
    let encoded = encode(json!({"msg": "héllo"}));
    assert!(is_control_frame(&encoded));
    assert_eq!(
        Decoder::default().feed(&encoded).unwrap(),
        [control(json!({"msg": "héllo"}))]
    );
}

#[test]
fn html_metacharacters_are_not_escaped() {
    assert!(encode(json!({"cmd": "<a&b>"})).contains("<a&b>"));
}

#[test]
fn mixed_data_and_control_round_trip() {
    let stream = encode_terminal_data("before\u{10}dle")
        + &encode(json!({"type": "hello", "n": 1}))
        + "after";
    let events = Decoder::default().feed(&stream).unwrap();
    assert_eq!(
        events,
        [
            data("before\u{10}dle"),
            control(json!({"type": "hello", "n": 1})),
            data("after")
        ]
    );
    assert_eq!(events[0].kind(), "data");
    assert_eq!(events[1].kind(), "control");
}

#[test]
fn int_and_float_stay_distinct_through_a_round_trip() {
    let encoded = frame(r#"{"i":1,"f":1.0,"big":123456789012345678901,"e":1e20}"#);
    let events = Decoder::default().feed(&encoded).unwrap();
    let Chunk::Control(payload) = &events[0] else {
        panic!("not control")
    };
    assert_eq!(
        encode_control_frame(payload),
        frame(r#"{"i":1,"f":1.0,"big":123456789012345678901,"e":1e+20}"#)
    );
}

#[test]
fn frame_split_at_every_offset() {
    let encoded = encode(json!({"type": "snapshot_req"}));
    for cut in 1..encoded.len() {
        let mut decoder = Decoder::default();
        let (head, tail) = encoded.split_at(cut);
        assert_eq!(decoder.feed(head).unwrap(), [], "cut {cut}");
        assert_eq!(
            decoder.feed(tail).unwrap(),
            [control(json!({"type": "snapshot_req"}))],
            "cut {cut}"
        );
    }
}

#[test]
fn escaped_dle_split_across_feeds() {
    let mut decoder = Decoder::default();
    assert_eq!(decoder.feed("abc\u{10}").unwrap(), [data("abc")]);
    assert_eq!(decoder.feed("\u{10}def").unwrap(), [data("\u{10}def")]);
}

#[test]
fn finish_after_plain_data_yields_nothing() {
    let mut decoder = Decoder::default();
    decoder.feed("tail").unwrap();
    assert_eq!(decoder.finish().unwrap(), []);
}

#[test]
fn finish_rejects_every_incomplete_construct() {
    let encoded = encode(json!({"type": "ping"}));
    for partial in [
        encoded.strip_suffix("\"}").unwrap(),
        "\u{10}\u{2}00",
        "x\u{10}",
    ] {
        let mut decoder = Decoder::default();
        decoder.feed(partial).unwrap();
        assert_eq!(decoder.finish().unwrap_err(), ProtocolError::Truncated);
        // The error clears the buffer.
        assert_eq!(decoder.finish().unwrap(), []);
    }
}

#[test]
fn payload_json_errors() {
    assert_eq!(feed_err(&frame("{}garbage")), "invalid control json");
    assert_eq!(feed_err(&frame("{not json}")), "invalid control json");
    assert_eq!(
        feed_err(&frame("[1,2,3]")),
        "control payload must be an object"
    );
}

#[test]
fn lone_surrogate_escape_is_accepted() {
    assert_eq!(
        Decoder::default()
            .feed(&frame(r#"{"a":"\ud800"}"#))
            .unwrap(),
        [Chunk::Garbled(map(json!({"a": "\u{fffd}"})))]
    );
}

#[test]
fn invalid_prefix_clears_the_buffer() {
    let mut decoder = Decoder::default();
    assert_eq!(
        decoder.feed("\u{10}Zoops").unwrap_err().to_string(),
        "invalid control prefix"
    );
    assert_eq!(decoder.feed("clean").unwrap(), [data("clean")]);
}

#[test]
fn invalid_headers() {
    for bad in [
        "\u{10}\u{2}zzzzzzzz:{}",
        "\u{10}\u{2}00000002X{}",
        "\u{10}\u{2}0000001F:{}",
        "\u{10}\u{2}é000000:{}",
    ] {
        assert_eq!(feed_err(bad), "invalid control header");
    }
}

#[test]
fn oversized_payload_is_rejected_from_the_header() {
    let header = format!("\u{10}\u{2}{:08x}:", MAX_CONTROL_PAYLOAD_BYTES + 1);
    assert_eq!(feed_err(&header), "control payload too large");
    let options = |max| DecoderOptions {
        max_control_payload_bytes: max,
        ..DecoderOptions::default()
    };
    let encoded = encode(json!({"type": "ping"}));
    assert_eq!(
        Decoder::new(options(4)).feed(&encoded).unwrap_err(),
        ProtocolError::PayloadTooLarge
    );
    // A configured limit above the protocol maximum does not raise it.
    assert_eq!(
        Decoder::new(options(usize::MAX)).feed(&header).unwrap_err(),
        ProtocolError::PayloadTooLarge
    );
}

/// Half of a character has no UTF-8, so the payload is not what was sent. Two
/// halves in the right order are a whole one, and `\\ud800` is a backslash.
#[test]
fn half_a_character_is_told() {
    for (text, whole) in [
        (r#"{"a":"\ud800"}"#, false),
        (r#"{"\udfff":1}"#, false),
        (r#"{"a":["\ude00\ud83d"]}"#, false),
        (r#"{"a":"\ud83d\ude00"}"#, true),
        (r#"{"a":"\\ud800"}"#, true),
        (r#"{"a":"\u00e9"}"#, true),
    ] {
        let events = Decoder::default().feed(&frame(text)).unwrap();
        let [event] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(matches!(event, Chunk::Control(_)), whole, "{text}");
        assert_eq!(event.kind(), "control");
    }
}

#[test]
fn depth_limit() {
    let nested = |n: usize| "{\"a\":".repeat(n) + "1" + &"}".repeat(n);
    assert_eq!(
        feed_err(&frame(&nested(33))),
        "control payload nests deeper than 32"
    );
    assert_eq!(
        feed_err(&frame(&nested(40))),
        "control payload nests deeper than 32"
    );
    assert_eq!(
        Decoder::default().feed(&frame(&nested(32))).unwrap().len(),
        1
    );
    let lists = format!("{{\"a\":{}{}}}", "[".repeat(40), "]".repeat(40));
    assert_eq!(
        feed_err(&frame(&lists)),
        "control payload nests deeper than 32"
    );
}

#[test]
fn infinite_numbers() {
    let refused = |payload: &str| feed_err(&frame(payload));
    for payload in ["{\"n\":[1E400]}", "{\"n\":-1.5e+999}"] {
        assert_eq!(refused(payload), "invalid control json");
    }
    // Whichever is met first, as the reference walks.
    let deep = |inside: &str| format!("{}{inside}{}", "[".repeat(40), "]".repeat(40));
    let first = format!("{{\"a\":{},\"n\":1e999}}", deep("1"));
    assert_eq!(refused(&first), "invalid control json");
    let hidden = format!("{{\"a\":{}}}", deep("1e999"));
    assert_eq!(refused(&hidden), "control payload nests deeper than 32");
    for finite in ["1e308", "1e-999", &"9".repeat(400)] {
        let payload = frame(&format!("{{\"n\":{finite}}}"));
        assert_eq!(Decoder::default().feed(&payload).unwrap().len(), 1);
    }
}

#[test]
fn pathological_depth_keeps_the_error_and_the_stack() {
    let n = 100_000;
    let (open, close) = ("[".repeat(n), "]".repeat(n));
    assert_eq!(
        feed_err(&frame(&format!("{{\"a\":{open}{close}}}"))),
        "control payload nests deeper than 32"
    );
    assert_eq!(feed_err(&frame(&open)), "invalid control json");
    assert_eq!(
        feed_err(&frame(&format!("{open}{close}"))),
        "control payload must be an object"
    );
    // Brackets inside a string are not nesting.
    let quoted = frame(&format!("{{\"a\":\"\\\"{open}\"}}"));
    assert_eq!(Decoder::default().feed(&quoted).unwrap().len(), 1);
}

#[test]
fn configured_depth() {
    let at = |depth, payload: &str| {
        Decoder::new(DecoderOptions {
            max_frame_depth: depth,
            ..DecoderOptions::default()
        })
        .feed(&frame(payload))
    };
    assert_eq!(at(1, "{\"a\":[]}").unwrap_err(), ProtocolError::TooDeep(1));
    assert!(at(1, "{\"a\":1}").is_ok());
    let deep = |n: usize| "{\"a\":".repeat(n) + "1" + &"}".repeat(n);
    assert!(at(1000, &deep(127)).is_ok());
    assert_eq!(
        at(1000, &deep(128)).unwrap_err(),
        ProtocolError::TooDeep(127)
    );
}

/// Each limit is the most that is accepted.
#[test]
fn exactly_the_limit_is_accepted() {
    let limited = || {
        Decoder::new(DecoderOptions {
            max_control_payload_bytes: 7,
            max_buffer_bytes: 20,
            ..DecoderOptions::default()
        })
    };
    let seven = frame(r#"{"a":1}"#);
    assert_eq!(limited().feed(&seven).unwrap(), [control(json!({"a": 1}))]);
    assert!(matches!(
        limited().feed(&frame(r#"{"a":10}"#)),
        Err(ProtocolError::PayloadTooLarge)
    ));
    let full = "x".repeat(20);
    assert_eq!(limited().feed(&full).unwrap(), [data(&full)]);
    assert!(matches!(
        limited().feed(&"x".repeat(21)),
        Err(ProtocolError::BufferOverflow { total: 21, max: 20 })
    ));
}

/// Many containers side by side are not deep.
#[test]
fn siblings_do_not_add_up_to_depth() {
    let payload = json!({"rows": vec![json!([{}]); 200]});
    let decoded = Decoder::default().feed(&encode(payload.clone()));
    assert_eq!(decoded.unwrap(), [control(payload)]);
}

#[test]
fn buffer_overflow_reports_once() {
    let (on_error, calls) = hook();
    let mut decoder = Decoder::new(DecoderOptions {
        max_buffer_bytes: 8,
        on_error: Some(on_error),
        ..DecoderOptions::default()
    });
    decoder.feed("\u{10}\u{2}0000").unwrap();
    assert_eq!(
        decoder.feed("00000").unwrap_err().to_string(),
        "control frame buffer overflow: 11 > 8"
    );
    assert_eq!(*calls.lock().unwrap(), ["control_frame_protocol_error"]);
    assert_eq!(decoder.feed("ok").unwrap(), [data("ok")]);
}

#[test]
fn error_hook_fires_once_per_error() {
    let (on_error, calls) = hook();
    let mut decoder = Decoder::new(DecoderOptions {
        on_error: Some(on_error),
        ..DecoderOptions::default()
    });
    decoder.feed("\u{10}Z").unwrap_err();
    assert_eq!(calls.lock().unwrap().len(), 1);
    decoder.feed(&frame("[]")).unwrap_err();
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn payload_length_splitting_a_character() {
    let split = "\u{10}\u{2}00000001:é";
    assert_eq!(feed_err(split), "invalid control payload length");
    assert!(!is_control_frame(split));
}

#[test]
fn is_control_frame_cases() {
    let encoded = encode(json!({"type": "ping"}));
    let trailing = format!("{encoded}trailing");
    let oversized = frame(&"x".repeat(MAX_CONTROL_PAYLOAD_BYTES + 1));
    let largest = frame(&"x".repeat(MAX_CONTROL_PAYLOAD_BYTES));
    let cases: &[(&str, bool)] = &[
        (&encoded, true),
        (&largest, true),
        ("", false),
        ("short", false),
        (&trailing, false),
        (encoded.strip_suffix('}').unwrap(), false),
        ("plain terminal data", false),
        ("\u{10}\u{2}XXXXXXXX:{}", false),
        ("\u{10}\u{2}00000002x{}", false),
        ("\u{10}\u{2}0000000A:{\"a\":1234}", false),
        (&oversized, false),
    ];
    for (input, want) in cases {
        assert_eq!(is_control_frame(input), *want, "{input:.30}");
    }
}

#[test]
fn consecutive_frames() {
    let stream = encode(json!({"type": "ping"})) + &encode(json!({"type": "pong"}));
    assert_eq!(
        Decoder::default().feed(&stream).unwrap(),
        [
            control(json!({"type": "ping"})),
            control(json!({"type": "pong"}))
        ]
    );
}

#[test]
fn latin1_shim_round_trips_every_byte() {
    let raw: Vec<u8> = (0..=255).collect();
    assert_eq!(channel_str_to_bytes(&ws_bytes_to_channel_str(&raw)), raw);
    assert_eq!(channel_str_to_bytes("a→b"), b"a?b");
}

#[test]
fn high_bytes_survive_the_channel() {
    let raw = [0xC9, 0xCD, 0xBB, 0x10, 0xC8, 0xBC];
    let encoded = encode_terminal_data(&ws_bytes_to_channel_str(&raw));
    let events = Decoder::default().feed(&encoded).unwrap();
    let [Chunk::Data(decoded)] = events.as_slice() else {
        panic!("{events:?}")
    };
    assert_eq!(channel_str_to_bytes(decoded), raw);
}

/// A stream piece: well-formed, or drawn from the framing alphabet.
fn piece() -> impl Strategy<Value = String> {
    prop_oneof![
        strategies::text().prop_map(|text| encode_terminal_data(&text)),
        strategies::object().prop_map(|payload| encode_control_frame(&payload)),
        strategies::text(),
        "[\u{10}\u{2}0-9a-f:{}é]{0,16}",
        (0usize..12, "[{}\\[\\]\"a1é]{0,12}")
            .prop_map(|(n, body)| format!("\u{10}\u{2}{n:08x}:{body}")),
    ]
}

fn stream() -> impl Strategy<Value = String> {
    prop::collection::vec(piece(), 0..6).prop_map(|pieces| pieces.concat())
}

/// Feeds every chunk then finishes, merging adjacent data events: where the
/// data is cut is the only thing chunking may change.
fn decode_all<S: AsRef<str>>(chunks: &[S]) -> (Vec<Chunk>, Option<ProtocolError>) {
    let mut decoder = Decoder::default();
    let mut merged: Vec<Chunk> = Vec::new();
    let mut absorb = |events: Vec<Chunk>| {
        for event in events {
            match (merged.last_mut(), event) {
                (Some(Chunk::Data(last)), Chunk::Data(more)) => last.push_str(&more),
                (_, event) => merged.push(event),
            }
        }
    };
    for chunk in chunks {
        match decoder.feed(chunk.as_ref()) {
            Ok(events) => absorb(events),
            Err(err) => return (merged, Some(err)),
        }
    }
    match decoder.finish() {
        Ok(events) => absorb(events),
        Err(err) => return (merged, Some(err)),
    }
    (merged, None)
}

proptest! {
    #[test]
    fn control_frames_round_trip(payload in strategies::object()) {
        let encoded = encode_control_frame(&payload);
        prop_assert!(is_control_frame(&encoded));
        let (events, error) = decode_all(&[&encoded]);
        prop_assert_eq!(error, None);
        prop_assert_eq!(events.len(), 1);
        let Some(Chunk::Control(decoded)) = events.first() else { panic!("{events:?}") };
        prop_assert_eq!(encode_control_frame(decoded), encoded);
    }

    #[test]
    fn terminal_bytes_round_trip(raw in prop::collection::vec(any::<u8>(), 0..64)) {
        let (events, error) = decode_all(&[encode_terminal_data(&ws_bytes_to_channel_str(&raw))]);
        prop_assert_eq!(error, None);
        let back: Vec<u8> = events
            .iter()
            .flat_map(|event| match event {
                Chunk::Data(data) => channel_str_to_bytes(data),
                Chunk::Control(_) | Chunk::Garbled(_) => panic!("control from data"),
            })
            .collect();
        prop_assert_eq!(back, raw);
    }

    /// One character per feed decodes to the same thing as one feed, with
    /// the same error. Events before an error may differ, because a failing
    /// feed discards the ones it had decoded.
    #[test]
    fn decoding_ignores_chunk_boundaries(input in stream(), size in 1usize..5) {
        let chars: Vec<char> = input.chars().collect();
        let chunks: Vec<String> = chars.chunks(size).map(String::from_iter).collect();
        let (whole, whole_error) = decode_all(&[&input]);
        let (chunked, chunked_error) = decode_all(&chunks);
        prop_assert_eq!(&whole_error, &chunked_error);
        if whole_error.is_none() {
            prop_assert_eq!(whole, chunked);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(raw in prop::collection::vec(any::<u8>(), 0..256)) {
        let input = ws_bytes_to_channel_str(&raw);
        let _ = is_control_frame(&input);
        let _ = decode_all(&[&input]);
    }

    /// The structural predicate and the decoder agree on what a frame is.
    #[test]
    fn predicate_agrees_with_the_decoder(input in stream()) {
        let (events, error) = decode_all(&[&input]);
        if is_control_frame(&input) {
            prop_assert!(!matches!(
                error,
                Some(ProtocolError::InvalidPrefix | ProtocolError::InvalidHeader | ProtocolError::Truncated)
            ));
        } else {
            prop_assert!(!matches!(events.as_slice(), [Chunk::Control(_)]) || error.is_some());
        }
    }
}
