// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! WebSocket payloads: the reader takes anything, and what it understood
//! survives being encoded again.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::controlchannel::{encode_terminal_data, Chunk};
use provide_uterm::server::{encode_message, FrameReader, WsMessage};

fuzz_target!(|messages: Vec<Vec<u8>>| {
    let mut reader = FrameReader::new(4096);
    for message in messages {
        let text = WsMessage::Binary(message.into()).into_channel_text();
        let Ok(chunks) = reader.read(&text) else {
            return;
        };
        for chunk in chunks {
            let (wire, expected) = match chunk {
                Chunk::Data(data) => (encode_terminal_data(&data), Chunk::Data(data)),
                // Not what was sent, so it is not to be sent on.
                Chunk::Garbled(_) => continue,
                Chunk::Control(frame) => {
                    // These two types travel as terminal data.
                    if frame
                        .get("type")
                        .is_some_and(|t| t == "term" || t == "input")
                    {
                        continue;
                    }
                    (encode_message(&frame), Chunk::Control(frame))
                }
            };
            let again = FrameReader::new(1 << 20).read(&wire).unwrap();
            assert!(again == [expected] || again.is_empty());
        }
    }
});
