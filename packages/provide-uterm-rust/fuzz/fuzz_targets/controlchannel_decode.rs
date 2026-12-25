// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The inline stream decoder: no panic on any bytes, and the result does not
//! depend on where the input is cut.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::controlchannel::{
    encode_control_frame, is_control_frame, ws_bytes_to_channel_str, Chunk, Decoder, ProtocolError,
};

type Outcome = Result<(String, Vec<String>), ProtocolError>;

/// Terminal data, and control frames each tagged with its data offset.
fn decode<'a>(chunks: impl Iterator<Item = &'a str>) -> Outcome {
    let mut decoder = Decoder::default();
    let mut events = Vec::new();
    for chunk in chunks {
        events.extend(decoder.feed(chunk)?);
    }
    events.extend(decoder.finish()?);
    let (mut data, mut frames) = (String::new(), Vec::new());
    for event in events {
        match event {
            Chunk::Data(text) => data.push_str(&text),
            Chunk::Control(payload) | Chunk::Garbled(payload) => {
                let encoded = encode_control_frame(&payload);
                assert!(is_control_frame(&encoded));
                frames.push(format!("{}@{encoded}", data.len()));
            }
        }
    }
    Ok((data, frames))
}

fuzz_target!(|input: (u8, &[u8])| {
    let (size, raw) = input;
    let text = String::from_utf8(raw.to_vec()).unwrap_or_else(|_| ws_bytes_to_channel_str(raw));
    let _ = is_control_frame(&text);
    let size = usize::from(size % 16) + 1;
    let mut cuts: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .step_by(size)
        .collect();
    cuts.push(text.len());
    let chunked = decode(cuts.windows(2).map(|pair| &text[pair[0]..pair[1]]));
    assert_eq!(chunked, decode(std::iter::once(text.as_str())));
});
