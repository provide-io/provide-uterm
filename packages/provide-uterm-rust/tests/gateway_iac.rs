// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The telnet side of the gateway: the `CPython` corpus, the Go port's unit
//! tests, and properties of the parser.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use proptest::prelude::*;
use provide_uterm::colors::ColorMode;
use provide_uterm::gateway::*;
use serde_json::Value;

const IAC: u8 = 255;
const WONT: u8 = 252;
const WILL: u8 = 251;
const DO: u8 = 253;
const SB: u8 = 250;
const IP: u8 = 244;
const BREAK: u8 = 243;
const SE: u8 = 240;
const EOF: u8 = 236;
const TTYPE: u8 = 24;
const NEW_ENVIRON: u8 = 39;
const IS: u8 = 0;
const SEND: u8 = 1;
const VAR: u8 = 0;
const VALUE: u8 = 1;
const ESC: u8 = 2;
const USERVAR: u8 = 3;

fn corpus() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/iac_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect(path)).expect(path)
}

/// The corpus writes bytes as latin-1 text.
fn latin1(value: &Value) -> Vec<u8> {
    let text = value.as_str().unwrap();
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect()
}

fn env(value: &Value) -> BTreeMap<String, String> {
    let vars = value.as_object().unwrap().iter();
    vars.map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect()
}

fn mode(value: &Value) -> Option<ColorMode> {
    value.as_str().map(|name| name.parse().unwrap())
}

/// Feeds `chunks` to a negotiator that has asked its questions.
fn feed<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> (IacNegotiator, IacOutput) {
    let mut negotiator = IacNegotiator::new();
    negotiator.start_bytes();
    let mut all = IacOutput::default();
    for chunk in chunks {
        let out = negotiator.feed(chunk);
        all.reply.extend(out.reply);
        all.cleaned.extend(out.cleaned);
    }
    (negotiator, all)
}

/// `IAC SB option payload IAC SE`.
fn subnegotiation(option: u8, payload: &[u8]) -> Vec<u8> {
    [&[IAC, SB, option], payload, &[IAC, SE]].concat()
}

fn environ(payload: &[u8]) -> BTreeMap<String, String> {
    let stream = subnegotiation(NEW_ENVIRON, payload);
    feed([&stream[..]]).0.env().clone()
}

/// Each stream is in the corpus whole and byte by byte. How a stream is split
/// must not matter, so both are held to the result for the whole one. (The
/// reference that recorded the corpus lost an `IAC SE` split across two reads,
/// and with it the rest of the session.)
#[test]
fn golden_streams() {
    let doc = corpus();
    let rows = doc["streams"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    for row in rows {
        let name = &row["name"];
        let chunked = row["chunked"].as_bool().unwrap();
        let want = rows
            .iter()
            .find(|r| r["name"] == *name && r["chunked"] == false)
            .unwrap();
        let stream = latin1(&row["stream"]);
        let size = if chunked { 1 } else { stream.len().max(1) };
        assert_eq!(
            IacNegotiator::new().start_bytes(),
            latin1(&row["start"]),
            "{name}"
        );
        let (negotiator, out) = feed(stream.chunks(size));
        assert_eq!(out.cleaned, latin1(&want["cleaned"]), "{name} {chunked}");
        assert_eq!(out.reply, latin1(&want["reply"]), "{name} {chunked}");
        assert_eq!(negotiator.term(), want["term"].as_str().unwrap(), "{name}");
        assert_eq!(negotiator.env(), &env(&want["env"]), "{name} {chunked}");
        assert_eq!(negotiator.done(), want["done"].as_bool().unwrap(), "{name}");
        assert_eq!(
            negotiator.derived_colormode(),
            mode(&want["colormode"]),
            "{name}"
        );
    }
}

#[test]
fn golden_colours() {
    let doc = corpus();
    let rows = doc["colours"].as_array().unwrap();
    assert_eq!(rows.len(), 13);
    for row in rows {
        let term = row["term"].as_str().unwrap_or_default();
        let got = derive_colormode(term, &env(&row["env"]));
        assert_eq!(got, mode(&row["colormode"]), "{}", row["name"]);
    }
}

#[test]
fn derives_colormode() {
    use ColorMode::{Mode16, Mode256, Passthrough};
    for (term, var, want) in [
        ("", Some(("COLORTERM", "truecolor")), Some(Passthrough)),
        ("", Some(("COLORTERM", "24bit")), Some(Passthrough)),
        (
            "vt100",
            Some(("COLORTERM", " TrueColor ")),
            Some(Passthrough),
        ),
        ("xterm-direct", None, Some(Passthrough)),
        ("foo-truecolor", None, Some(Passthrough)),
        ("xterm-256color", None, Some(Mode256)),
        ("screen-256color", None, Some(Mode256)),
        ("xterm", None, Some(Mode16)),
        ("VT100", None, Some(Mode16)),
        ("", Some(("TERM", "linux")), Some(Mode16)),
        ("fancyterm", Some(("TERM", "linux")), None),
        ("", None, None),
    ] {
        let env = var.map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(
            derive_colormode(term, &env.into_iter().collect()),
            want,
            "{term} {var:?}"
        );
    }
}

#[test]
fn strips() {
    for (input, want) in [
        (
            &[IAC, WILL, TTYPE, b'h', b'i', IAC, IP, IAC, IAC][..],
            &[b'h', b'i', 0x03, 0xff][..],
        ),
        (
            &[IAC, SB, TTYPE, IS, b'x', IAC, SE, b'a', IAC, EOF],
            &[b'a', 0x04],
        ),
        (&[IAC, BREAK], &[0x03]),
        (&[b'a', IAC], b"a"),
        (&[b'a', IAC, WILL], b"a"),
        (&[IAC, 199, b'b'], b"b"),
        (&[IAC, SB, TTYPE, b'x', b'y'], b""),
    ] {
        assert_eq!(strip_iac(input), want, "{input:?}");
    }
}

#[test]
fn full_handshake() {
    let mut negotiator = IacNegotiator::new();
    assert!(negotiator.done(), "nothing asked yet");
    let start = negotiator.start_bytes();
    assert_eq!(start, [IAC, DO, TTYPE, IAC, DO, NEW_ENVIRON]);
    assert!(!negotiator.done());

    let out = negotiator.feed(&[IAC, WILL, TTYPE, IAC, WILL, NEW_ENVIRON]);
    let ask = [
        subnegotiation(TTYPE, &[SEND]),
        subnegotiation(NEW_ENVIRON, &[SEND]),
    ]
    .concat();
    assert_eq!(out.reply, ask);
    assert!(out.cleaned.is_empty());

    negotiator.feed(&subnegotiation(TTYPE, b"\0XTERM-256color"));
    assert_eq!(negotiator.term(), "xterm-256color");
    assert!(!negotiator.done());
    negotiator.feed(&subnegotiation(NEW_ENVIRON, b"\0\0COLORTERM\x01truecolor"));
    assert_eq!(negotiator.env()["COLORTERM"], "truecolor");
    assert!(negotiator.done());
    assert_eq!(negotiator.derived_colormode(), Some(ColorMode::Passthrough));
}

#[test]
fn only_known_offers_are_followed_up() {
    for (command, want) in [
        ([IAC, WILL, TTYPE], subnegotiation(TTYPE, &[SEND])),
        (
            [IAC, WILL, NEW_ENVIRON],
            subnegotiation(NEW_ENVIRON, &[SEND]),
        ),
        ([IAC, WILL, 1], vec![]),
        ([IAC, WONT, TTYPE], vec![]),
        ([IAC, DO, TTYPE], vec![]),
    ] {
        assert_eq!(IacNegotiator::new().feed(&command).reply, want);
        assert!(IacNegotiator::passive().feed(&command).reply.is_empty());
    }
}

/// An interrupt must reach the session, negotiating or not.
#[test]
fn interrupts_become_input() {
    let (_, out) = feed([&[b'a', IAC, IP, IAC, BREAK, IAC, EOF, IAC, SE, b'z'][..]]);
    assert_eq!(out.cleaned, b"a\x03\x03\x04z");
}

#[test]
fn oversized_subnegotiation_is_dropped() {
    for (len, want) in [
        (MAX_SUBNEGOTIATION_BYTES - 1, MAX_SUBNEGOTIATION_BYTES - 1),
        (MAX_SUBNEGOTIATION_BYTES, 0),
        (MAX_SUBNEGOTIATION_BYTES * 3, 0),
    ] {
        let mut stream = subnegotiation(TTYPE, &[&[IS][..], &vec![b'a'; len]].concat());
        stream.push(b'z');
        let (negotiator, out) = feed([&stream[..]]);
        assert_eq!(negotiator.term().len(), want, "{len}");
        assert_eq!(out.cleaned, b"z", "{len}");
        // The next one is judged on its own.
        let (negotiator, _) = feed([&stream[..], &subnegotiation(TTYPE, b"\0vt100")]);
        assert_eq!(negotiator.term(), "vt100");
    }
}

#[test]
fn ttype_payloads() {
    for (payload, want) in [
        (&b""[..], ""),
        (&[SEND, b'x'], ""),
        (b"\0 VT100 \x1f", "vt100"),
        (&[IS, IAC, IAC], "\u{ff}"),
    ] {
        let (negotiator, _) = feed([&subnegotiation(TTYPE, payload)[..]]);
        assert_eq!(negotiator.term(), want, "{payload:?}");
    }
}

#[test]
fn environ_payloads() {
    let pairs = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    };
    assert_eq!(environ(&[]), pairs(&[]));
    assert_eq!(environ(&[SEND]), pairs(&[]));
    // Neither VAR nor USERVAR.
    assert_eq!(environ(&[IS, 99, b'A']), pairs(&[]));
    assert_eq!(
        environ(&[IS, VAR, b'A', VALUE, b'1', USERVAR, b'B', VALUE, b'2']),
        pairs(&[("A", "1"), ("B", "2")])
    );
    assert_eq!(
        environ(&[IS, VAR, ESC, VAR, VALUE, ESC, VALUE, ESC]),
        pairs(&[("\0", "\u{1}\u{2}")])
    );
    // No name; no value.
    assert_eq!(environ(&[IS, VAR, VALUE, b'1']), pairs(&[]));
    assert_eq!(
        environ(&[IS, VAR, b'A', VAR, b'B']),
        pairs(&[("A", ""), ("B", "")])
    );
}

/// Bytes that are mostly telnet's own, so sequences of every kind come up.
fn telnet_bytes() -> impl Strategy<Value = Vec<u8>> {
    let byte = prop_oneof![
        4 => Just(IAC),
        6 => prop::sample::select(vec![
            WILL, WONT, DO, 254, SB, SE, IP, BREAK, EOF, TTYPE, NEW_ENVIRON, 0, 1, 2, 3,
        ]),
        3 => any::<u8>(),
    ];
    prop::collection::vec(byte, 0..200)
}

proptest! {
    #[test]
    fn splitting_the_input_changes_nothing(
        stream in telnet_bytes(),
        cuts in prop::collection::vec(1usize..20, 0..40),
    ) {
        let (whole, whole_out) = feed([&stream[..]]);
        let mut rest = &stream[..];
        let mut chunks = Vec::new();
        for cut in cuts {
            let (chunk, after) = rest.split_at(cut.min(rest.len()));
            chunks.push(chunk);
            rest = after;
        }
        chunks.push(rest);
        let (split, split_out) = feed(chunks);
        prop_assert_eq!(split_out, whole_out);
        prop_assert_eq!(split.term(), whole.term());
        prop_assert_eq!(split.env(), whole.env());
        prop_assert_eq!(split.done(), whole.done());
    }

    #[test]
    fn output_is_bounded_and_well_formed(stream in telnet_bytes()) {
        let (negotiator, out) = feed([&stream[..]]);
        prop_assert!(out.cleaned.len() <= stream.len());
        // Three bytes of offer cost six of answer.
        prop_assert!(out.reply.len() <= stream.len() * 2);
        prop_assert!(strip_iac(&out.reply).is_empty());
        prop_assert_eq!(&strip_iac(&stream), &out.cleaned);
        prop_assert!(negotiator.term().chars().count() <= MAX_SUBNEGOTIATION_BYTES);
    }

    /// Input escaped as telnet asks comes back as it was typed.
    #[test]
    fn escaped_input_round_trips(typed in prop::collection::vec(any::<u8>(), 0..200)) {
        let escaped: Vec<u8> = typed
            .iter()
            .flat_map(|&b| std::iter::repeat_n(b, if b == IAC { 2 } else { 1 }))
            .collect();
        prop_assert_eq!(strip_iac(&escaped), typed);
    }

    #[test]
    fn environment_round_trips(
        vars in prop::collection::btree_map("[!-~]{1,12}", "[ -~]{0,12}", 0..8),
    ) {
        let mut payload = vec![IS];
        for (name, value) in &vars {
            payload.push(USERVAR);
            payload.extend(name.bytes());
            payload.push(VALUE);
            payload.extend(value.bytes());
        }
        prop_assert_eq!(environ(&payload), vars);
    }
}
