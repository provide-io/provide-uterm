// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The logical frames of an untrusted peer: no panic, and what decodes
//! survives being sent back.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::client::{encode_logical_frame, LogicalFrameDecoder, WsRole};

fuzz_target!(|input: (bool, Vec<String>)| {
    let (browser, chunks) = input;
    let role = if browser {
        WsRole::Browser
    } else {
        WsRole::Worker
    };
    let mut decoder = LogicalFrameDecoder::new(role);
    let mut frames = Vec::new();
    for chunk in &chunks {
        frames.extend(decoder.feed(chunk).unwrap_or_default());
    }
    frames.extend(decoder.finish().unwrap_or_default());
    for frame in frames {
        // A control payload can call itself terminal data; then only its text
        // counts, and anything unencodable is an error.
        let Ok(encoded) = encode_logical_frame(&frame) else {
            continue;
        };
        let mut again = LogicalFrameDecoder::new(role);
        let echoed = again.feed(&encoded).expect("own encoding");
        assert!(again.finish().expect("complete").is_empty());
        if !matches!(
            frame.get("type").and_then(|t| t.as_str()),
            Some("input" | "term")
        ) {
            assert_eq!(echoed, [frame]);
        }
    }
});
