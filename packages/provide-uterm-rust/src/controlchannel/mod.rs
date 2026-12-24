// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Inline DLE/STX control framing: terminal data and JSON control messages
//! mixed in one WebSocket stream.
//!
//! Terminal data travels with every DLE doubled. A control frame is
//! `DLE STX`, eight lowercase hex digits giving the UTF-8 byte length of the
//! payload, `:`, then the compact JSON payload.
//!
//! Buffers are `str`, so the declared byte length maps onto string byte
//! offsets; a length that splits a multi-byte character is a protocol error.
//! Raw terminal bytes enter the string-typed channel through the latin-1 shim
//! ([`ws_bytes_to_channel_str`] / [`channel_str_to_bytes`]).

mod decoder;
mod wsbytes;

#[cfg(test)]
mod tests;

use serde_json::{Map, Value};

use crate::pycompat::{dumps_map, DumpsOptions};

pub use decoder::{Chunk, Decoder, DecoderOptions, ErrorHook, ProtocolError};
pub use wsbytes::{channel_str_to_bytes, ws_bytes_to_channel_str};

/// First frame magic character; doubled when it occurs in terminal data.
pub const DLE: &str = "\u{10}";
/// Second frame magic character.
pub const STX: &str = "\u{2}";

const DLE_BYTE: u8 = 0x10;
const STX_BYTE: u8 = 0x02;
/// `DLE STX`, eight hex digits and `:`.
const HEADER_BYTES: usize = 11;
/// Protocol maximum for a single control payload (1 MiB).
const MAX_CONTROL_PAYLOAD_BYTES: usize = 1_048_576;

/// Encodes terminal data for the inline stream by doubling every DLE.
#[must_use]
pub fn encode_terminal_data(data: &str) -> String {
    data.replace(DLE, "\u{10}\u{10}")
}

/// Encodes a control payload for the inline stream.
///
/// The JSON is `json.dumps(payload, ensure_ascii=False, separators=(",", ":"))`
/// byte for byte: key order is preserved and floats keep Python's spelling.
#[must_use]
pub fn encode_control_frame(payload: &Map<String, Value>) -> String {
    let serialized = dumps_map(payload, &DumpsOptions::WIRE);
    format!("{DLE}{STX}{:08x}:{serialized}", serialized.len())
}

/// Parses a frame header and returns the payload length.
///
/// Only the canonical lowercase spelling is accepted, so the decoder and
/// [`is_control_frame`] agree on what is a frame.
fn parse_header(header: &[u8; HEADER_BYTES]) -> Option<usize> {
    let [DLE_BYTE, STX_BYTE, digits @ .., b':'] = header else {
        return None;
    };
    // Eight hex digits always fit in 32 bits.
    digits.iter().try_fold(0usize, |acc, b| {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            _ => return None,
        };
        Some((acc << 4) | usize::from(digit))
    })
}

/// Reports whether `message` is exactly one control frame.
///
/// The check is structural: magic, header syntax, the payload size limit, and
/// that the declared payload bytes are exactly what follows.
#[must_use]
pub fn is_control_frame(message: &str) -> bool {
    message
        .as_bytes()
        .split_first_chunk()
        .and_then(|(header, payload)| Some((parse_header(header)?, payload.len())))
        .is_some_and(|(declared, actual)| {
            declared <= MAX_CONTROL_PAYLOAD_BYTES && declared == actual
        })
}
