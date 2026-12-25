// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use proptest::prelude::*;
use TelnetCommand::{Do, Will, Wont};

const IAC: u8 = TELNET_IAC;
const SB: u8 = TELNET_SB;
const SE: u8 = TELNET_SE;

fn negotiate(command: TelnetCommand, option: u8) -> TelnetEvent {
    TelnetEvent::Negotiate { command, option }
}

/// (name, input, last, payload, consumed, events)
type Case<'a> = (&'a str, &'a [u8], bool, &'a [u8], usize, Vec<TelnetEvent>);

/// The table of Go's `TestParseTelnetBuffer`.
#[test]
fn parses_every_kind_of_sequence() {
    let cases: Vec<Case<'_>> = vec![
        ("plain data", b"hello", false, b"hello", 5, vec![]),
        ("empty", b"", false, b"", 0, vec![]),
        ("doubled iac", b"A\xff\xffB", false, b"A\xffB", 4, vec![]),
        (
            "DO",
            &[IAC, TELNET_DO, 0],
            false,
            b"",
            3,
            vec![negotiate(Do, 0)],
        ),
        (
            "WILL then data",
            &[IAC, TELNET_WILL, 1, b'X'],
            false,
            b"X",
            4,
            vec![negotiate(Will, 1)],
        ),
        (
            "subnegotiation",
            &[IAC, SB, 24, 1, IAC, SE],
            false,
            b"",
            6,
            vec![TelnetEvent::Subnegotiation(vec![24, 1])],
        ),
        ("unknown command", &[IAC, 200, b'Y'], false, b"Y", 3, vec![]),
        ("trailing iac", b"A\xff", false, b"A", 1, vec![]),
        ("trailing iac, last", b"A\xff", true, b"A\xff", 2, vec![]),
        ("half a DO", b"A\xff\xfd", false, b"A", 1, vec![]),
        (
            "half a DO, last",
            b"A\xff\xfd",
            true,
            b"A\xff\xfd",
            3,
            vec![],
        ),
        ("half a SB", b"A\xff\xfa\x18hi", false, b"A", 1, vec![]),
        (
            "half a SB, last",
            b"A\xff\xfa\x18hi",
            true,
            b"A\xff\xfa\x18hi",
            6,
            vec![],
        ),
        ("lone iac", b"\xff", false, b"", 0, vec![]),
        (
            "mixed",
            &[b'h', IAC, TELNET_WONT, 31, b'i', IAC, IAC],
            false,
            b"hi\xff",
            7,
            vec![negotiate(Wont, 31)],
        ),
    ];
    for (name, input, last, payload, consumed, events) in cases {
        let got = parse_telnet_buffer(input, last);
        assert_eq!(got.payload, payload, "{name}");
        assert_eq!(got.consumed, consumed, "{name}");
        assert_eq!(got.events, events, "{name}");
    }
}

#[test]
fn finds_the_end_of_a_subnegotiation() {
    assert_eq!(find_iac_se(&[24, 1, IAC, SE]), Some(2));
    assert_eq!(find_iac_se(&[24, 1, 2, 3]), None);
    assert_eq!(find_iac_se(&[1, IAC]), None);
}

#[test]
fn an_unterminated_subnegotiation_is_recognised_incrementally() {
    assert!(awaits_subnegotiation_end(&[IAC, SB, 24, IAC], 0));
    // The pair may straddle the bytes seen before and the new ones.
    assert!(!awaits_subnegotiation_end(&[IAC, SB, 24, IAC, SE], 4));
    assert!(awaits_subnegotiation_end(&[IAC, SB], 0));
    assert!(!awaits_subnegotiation_end(&[IAC], 0));
    assert!(!awaits_subnegotiation_end(b"text", 0));
}

#[test]
fn escapes_outgoing_data() {
    assert_eq!(escape_outgoing(&[0x7f, IAC, b'a']), [0x08, IAC, IAC, b'a']);
    assert_eq!(escape_iac(&[IAC, 5, IAC]), [IAC, IAC, 5, IAC, IAC]);
    assert_eq!(escape_iac(b""), b"");
}

#[test]
fn builds_option_sequences() {
    assert_eq!(build_will(TELNET_ECHO), [255, 251, 1]);
    assert_eq!(build_wont(TELNET_NAWS), [255, 252, 31]);
    assert_eq!(build_do(TELNET_SGA), [255, 253, 3]);
    assert_eq!(build_dont(TELNET_BINARY), [255, 254, 0]);
}

/// Bytes weighted towards the ones the parser treats specially.
fn wire() -> impl Strategy<Value = Vec<u8>> {
    let byte = prop_oneof![
        3 => Just(IAC), 1 => Just(SB), 2 => Just(SE),
        2 => 250u8..=254, 2 => any::<u8>(),
    ];
    prop::collection::vec(byte, 0..64)
}

proptest! {
    /// Any bytes parse, consumption never passes the end, and at the end of
    /// the stream everything is consumed.
    #[test]
    fn parsing_is_total(input in wire()) {
        let partial = parse_telnet_buffer(&input, false);
        prop_assert!(partial.consumed <= input.len());
        prop_assert!(partial.payload.len() <= partial.consumed);
        prop_assert_eq!(parse_telnet_buffer(&input, true).consumed, input.len());
        // The unconsumed rest is stable: parsing it again finds nothing.
        let rest = &input[partial.consumed..];
        prop_assert_eq!(parse_telnet_buffer(rest, false), ParsedTelnet::default());
    }

    /// Feeding a stream in pieces yields what feeding it whole does, and the
    /// scan shortcut never skips a parse that would have found something.
    #[test]
    fn chunking_does_not_matter(input in wire(), cuts in prop::collection::vec(1usize..8, 1..64)) {
        let whole = parse_telnet_buffer(&input, false);
        let (mut payload, mut events, mut buf) = (Vec::new(), Vec::new(), Vec::new());
        let (mut rest, mut cuts) = (input.as_slice(), cuts.iter().cycle());
        while !rest.is_empty() {
            let (chunk, tail) = rest.split_at(rest.len().min(*cuts.next().unwrap()));
            rest = tail;
            let scanned = buf.len();
            buf.extend_from_slice(chunk);
            let parsed = parse_telnet_buffer(&buf, false);
            if awaits_subnegotiation_end(&buf, scanned) {
                prop_assert_eq!(parsed, ParsedTelnet::default());
                continue;
            }
            buf.drain(..parsed.consumed);
            payload.extend(parsed.payload);
            events.extend(parsed.events);
        }
        prop_assert_eq!(payload, whole.payload);
        prop_assert_eq!(events, whole.events);
        prop_assert_eq!(buf.as_slice(), &input[whole.consumed..]);
    }

    /// Escaped data comes back exactly, with no control event in it.
    #[test]
    fn escaping_round_trips(data in wire()) {
        let parsed = parse_telnet_buffer(&escape_iac(&data), false);
        prop_assert_eq!(parsed.payload, data);
        prop_assert!(parsed.events.is_empty());
    }
}
