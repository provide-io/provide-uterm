// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Binary tunnel frames. Port of `provide/uterm/tunnel/protocol.py`.

use serde_json::{Map, Value};

use crate::pycompat::{dumps_map, loads, DumpsOptions};

/// JSON control messages (open, resize, snapshot).
pub const CHANNEL_CONTROL: u8 = 0x00;
/// Raw terminal bytes.
pub const CHANNEL_DATA: u8 = 0x01;
/// Raw TCP relay bytes.
pub const CHANNEL_TCP: u8 = 0x02;
/// HTTP inspection JSON.
pub const CHANNEL_HTTP: u8 = 0x03;

/// No special semantics.
pub const FLAG_DATA: u8 = 0x00;
/// End of the channel's data stream.
pub const FLAG_EOF: u8 = 0x01;

/// A malformed frame or control message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    /// Fewer than the two header bytes.
    #[error("frame too short")]
    FrameTooShort,
    /// A control message without a `type`.
    #[error("control message must have a 'type' key")]
    MissingType,
    /// A control payload that is not UTF-8 JSON.
    #[error("invalid control payload")]
    InvalidControl,
    /// A control payload that is JSON but not an object.
    #[error("control payload must be a JSON object")]
    ControlNotObject,
}

/// A decoded tunnel frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The channel byte.
    pub channel: u8,
    /// The flags byte.
    pub flags: u8,
    /// Everything after the header.
    pub payload: Vec<u8>,
}

impl Frame {
    /// Whether the EOF flag is set.
    #[must_use]
    pub fn is_eof(&self) -> bool {
        self.flags & FLAG_EOF != 0
    }

    /// Whether this is a control-channel frame.
    #[must_use]
    pub fn is_control(&self) -> bool {
        self.channel == CHANNEL_CONTROL
    }
}

/// Encodes `[channel][flags][payload]`.
#[must_use]
pub fn encode_frame(channel: u8, payload: &[u8], flags: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(2));
    out.extend_from_slice(&[channel, flags]);
    out.extend_from_slice(payload);
    out
}

/// Decodes a frame.
///
/// # Errors
///
/// [`ProtocolError::FrameTooShort`] for fewer than two bytes.
pub fn decode_frame(data: &[u8]) -> Result<Frame, ProtocolError> {
    match data {
        [channel, flags, payload @ ..] => Ok(Frame {
            channel: *channel,
            flags: *flags,
            payload: payload.to_vec(),
        }),
        _ => Err(ProtocolError::FrameTooShort),
    }
}

/// Wraps an already-serialised JSON body as a control frame.
#[must_use]
pub fn encode_control_bytes(payload: &[u8]) -> Vec<u8> {
    encode_frame(CHANNEL_CONTROL, payload, FLAG_DATA)
}

/// Encodes a control message as compact JSON on the control channel, keys in
/// the order given.
///
/// # Errors
///
/// [`ProtocolError::MissingType`] without a `type` key.
pub fn encode_control(msg: &Map<String, Value>) -> Result<Vec<u8>, ProtocolError> {
    if !msg.contains_key("type") {
        return Err(ProtocolError::MissingType);
    }
    Ok(encode_control_bytes(
        dumps_map(msg, &DumpsOptions::COMPACT).as_bytes(),
    ))
}

/// Parses a control payload.
///
/// # Errors
///
/// [`ProtocolError`] if the payload is not a UTF-8 JSON object.
pub fn decode_control(payload: &[u8]) -> Result<Map<String, Value>, ProtocolError> {
    let text = std::str::from_utf8(payload).map_err(|_| ProtocolError::InvalidControl)?;
    match loads(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(ProtocolError::ControlNotObject),
        Err(_) => Err(ProtocolError::InvalidControl),
    }
}
