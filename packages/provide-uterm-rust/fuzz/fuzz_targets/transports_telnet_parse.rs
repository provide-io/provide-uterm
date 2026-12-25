// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The telnet parser: no panic, everything is consumed at the end of the
//! stream, cutting the input anywhere changes nothing, and escaping round-trips.
//!
//! The first byte is where to cut; the rest is the stream.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::transports::{escape_iac, parse_telnet_buffer};

fuzz_target!(|data: &[u8]| {
    let Some((cut, stream)) = data.split_first() else {
        return;
    };
    let whole = parse_telnet_buffer(stream, false);
    assert_eq!(parse_telnet_buffer(stream, true).consumed, stream.len());

    let (first, second) = stream.split_at(usize::from(*cut).min(stream.len()));
    let mut parsed = parse_telnet_buffer(first, false);
    let rest = [&first[parsed.consumed..], second].concat();
    let tail = parse_telnet_buffer(&rest, false);
    parsed.payload.extend(tail.payload);
    parsed.events.extend(tail.events);
    assert_eq!(parsed.payload, whole.payload);
    assert_eq!(parsed.events, whole.events);
    assert_eq!(rest.len() - tail.consumed, stream.len() - whole.consumed);

    let escaped = parse_telnet_buffer(&escape_iac(stream), false);
    assert_eq!(escaped.payload, stream);
    assert!(escaped.events.is_empty());
});
