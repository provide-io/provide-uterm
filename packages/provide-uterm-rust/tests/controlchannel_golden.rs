// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the shared control-channel corpora: the cross-language fuzz
//! corpus, the Go conformance vectors, and the `TypeScript` port's `CPython`
//! golden.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use provide_uterm::controlchannel::{
    encode_control_frame, encode_terminal_data, is_control_frame, Chunk, Decoder, DecoderOptions,
};
use provide_uterm::pycompat::loads;
use serde_json::Value;

const FUZZ: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../conformance/fuzz/control_channel_fuzz.json"
);
const VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/conformance/testdata/vectors.json"
);
const TS_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/control_channel_golden.json"
);

fn read(path: &str) -> Value {
    loads(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn b64(value: &Value) -> String {
    String::from_utf8(STANDARD.decode(text(value)).unwrap()).unwrap()
}

fn encode(payload: &Value) -> String {
    encode_control_frame(payload.as_object().unwrap())
}

/// Every family is pinned by size and id prefix so none can shrink unseen.
fn fuzz_family(name: &str, prefix: &str, count: usize) -> Vec<Value> {
    let corpus = read(FUZZ);
    assert_eq!(corpus["schema"], "provide-uterm/control-channel-fuzz/1");
    assert_eq!(corpus["counts"][name].as_u64(), Some(count as u64));
    let cases = list(&corpus[name]).to_vec();
    assert_eq!(cases.len(), count);
    assert!(cases.iter().all(|c| text(&c["id"]).starts_with(prefix)));
    cases
}

struct Drive {
    events: Vec<Chunk>,
    error: Option<String>,
    on_error: Vec<String>,
}

/// Feeds `chunks`, stopping at the first error and keeping earlier events.
fn drive(chunks: &[String], finish: bool) -> Drive {
    let codes = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&codes);
    let mut decoder = Decoder::new(DecoderOptions {
        on_error: Some(Box::new(move |code| {
            sink.lock().unwrap().push(code.to_owned());
        })),
        ..DecoderOptions::default()
    });
    let mut events = Vec::new();
    let mut run = || {
        for chunk in chunks {
            events.extend(decoder.feed(chunk)?);
        }
        if finish {
            events.extend(decoder.finish()?);
        }
        Ok::<_, provide_uterm::controlchannel::ProtocolError>(())
    };
    let error = run().err().map(|e| e.to_string());
    let on_error = codes.lock().unwrap().clone();
    Drive {
        events,
        error,
        on_error,
    }
}

fn compare(label: &str, got: &Drive, want: &Value, data_of: fn(&Value) -> String) {
    assert_eq!(
        got.error.as_deref(),
        want["error"].as_str(),
        "{label}: error"
    );
    let hooks: Vec<&str> = list(&want["on_error"]).iter().map(text).collect();
    assert_eq!(got.on_error, hooks, "{label}: on_error");
    let events: Vec<Chunk> = list(&want["events"])
        .iter()
        .map(|event| match text(&event["kind"]) {
            "data" => Chunk::Data(data_of(event)),
            "control" => Chunk::Control(event["control"].as_object().unwrap().clone()),
            other => panic!("{label}: unknown event kind {other}"),
        })
        .collect();
    assert_eq!(got.events, events, "{label}: events");
}

fn replay_decode(cases: &[Value]) -> usize {
    let mut divergent = 0;
    for case in cases {
        let id = text(&case["id"]);
        let chunks: Vec<String> = list(&case["chunks_b64"]).iter().map(b64).collect();
        let finish = case["finish"].as_bool().unwrap();
        let data_of = |event: &Value| b64(&event["data_b64"]);
        compare(id, &drive(&chunks, finish), &case["chunked"], data_of);
        compare(
            id,
            &drive(&[chunks.concat()], finish),
            &case["single"],
            data_of,
        );
        divergent += usize::from(case["chunked"]["events"] != case["single"]["events"]);
    }
    divergent
}

#[test]
fn fuzz_envelope() {
    let corpus = read(FUZZ);
    assert_eq!(
        corpus["generator"],
        "conformance/fuzz/gen_control_channel_fuzz.py"
    );
    assert_eq!(corpus["limits"]["header_bytes"].as_u64(), Some(11));
    assert_eq!(
        corpus["limits"]["max_control_payload_bytes"].as_u64(),
        Some(1_048_576)
    );
    assert_eq!(corpus["limits"]["max_frame_depth"].as_u64(), Some(32));
    assert_eq!(corpus["counts"].as_object().unwrap().len(), 6);
}

#[test]
fn fuzz_encode_data() {
    for case in fuzz_family("encode_data", "CCF-ED-", 96) {
        assert_eq!(
            encode_terminal_data(&b64(&case["in_b64"])),
            b64(&case["out_b64"])
        );
    }
}

#[test]
fn fuzz_encode_control() {
    for case in fuzz_family("encode_control", "CCF-EC-", 96) {
        assert_eq!(
            encode(&case["payload"]),
            b64(&case["out_b64"]),
            "{}",
            case["id"]
        );
    }
}

#[test]
fn fuzz_is_control_frame() {
    for case in fuzz_family("is_control_frame", "CCF-PR-", 128) {
        assert_eq!(
            Some(is_control_frame(&b64(&case["in_b64"]))),
            case["out"].as_bool(),
            "{}",
            case["id"]
        );
    }
}

#[test]
fn fuzz_decode() {
    let divergent = replay_decode(&fuzz_family("decode", "CCF-DC-", 192));
    assert!(divergent > 0, "corpus no longer exercises buffering");
}

#[test]
fn fuzz_regressions() {
    let cases = fuzz_family("regressions", "CCF-REG-", 6);
    assert!(cases.iter().all(|c| !text(&c["note"]).trim().is_empty()));
    replay_decode(&cases);
}

/// Recorded-not-asserted for the other ports; this one reproduces `CPython`'s
/// bytes for all six.
#[test]
fn fuzz_serializer_divergences_match_cpython() {
    for case in fuzz_family("serializer_divergences", "CCF-SD-", 6) {
        assert_eq!(
            encode(&case["payload"]),
            b64(&case["cpython_out_b64"]),
            "{}",
            case["id"]
        );
    }
}

#[test]
fn conformance_control_frames() {
    let vectors = read(VECTORS);
    let cases = list(&vectors["control_frames"]);
    assert_eq!(cases.len(), 5);
    for case in cases {
        let wire = b64(&case["wire_b64"]);
        let payload = case["payload"].as_object().unwrap();
        let got = drive(std::slice::from_ref(&wire), true);
        assert_eq!(got.error, None);
        assert_eq!(got.events, [Chunk::Control(payload.clone())]);
        // Re-encoding the decoded frame keeps key order, so it is byte-exact.
        let [Chunk::Control(decoded)] = got.events.as_slice() else {
            panic!("not one control frame")
        };
        assert_eq!(encode_control_frame(decoded), wire);
        // The recorded payload has sorted keys, so only its meaning matches.
        let again = drive(&[encode_control_frame(payload)], true);
        assert_eq!(again.events, got.events);
    }
}

#[test]
fn conformance_terminal_data() {
    let vectors = read(VECTORS);
    let cases = list(&vectors["terminal_data"]);
    assert_eq!(cases.len(), 4);
    for case in cases {
        assert_eq!(
            encode_terminal_data(text(&case["raw"])),
            b64(&case["wire_b64"])
        );
    }
}

#[test]
fn typescript_corpus() {
    let corpus = read(TS_GOLDEN);
    for case in list(&corpus["encode_data"]) {
        assert_eq!(
            encode_terminal_data(text(&case["data"])),
            text(&case["out"])
        );
    }
    for case in list(&corpus["encode_control"]) {
        assert_eq!(encode(&case["payload"]), text(&case["out"]));
    }
    for case in list(&corpus["float_divergences"]) {
        assert_eq!(encode(&case["payload"]), text(&case["cpython"]));
    }
    for case in list(&corpus["is_control_frame"]) {
        assert_eq!(
            Some(is_control_frame(text(&case["message"]))),
            case["out"].as_bool()
        );
    }
    let decode = list(&corpus["decode"]);
    let reject = list(&corpus["reject"]);
    assert_eq!((decode.len(), reject.len()), (21, 13));
    for case in decode.iter().chain(reject) {
        let chunks: Vec<String> = list(&case["chunks"])
            .iter()
            .map(|c| text(c).to_owned())
            .collect();
        let finish = case.get("finish").is_none_or(|f| f.as_bool().unwrap());
        compare(
            text(&case["name"]),
            &drive(&chunks, finish),
            case,
            |event| text(&event["data"]).to_owned(),
        );
    }
}
