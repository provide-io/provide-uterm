// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Incremental decoder for the inline control-frame stream.

use serde::de::IgnoredAny;
use serde_json::{Map, Number, Value};
use thiserror::Error;

use super::{parse_header, DLE, MAX_CONTROL_PAYLOAD_BYTES};
use crate::pycompat::{has_lone_surrogate, loads, replace_lone_surrogates};

const DEFAULT_MAX_BUFFER_BYTES: usize = 10_485_760;
const DEFAULT_MAX_FRAME_DEPTH: usize = 32;
/// Deepest nesting `serde_json` parses into a `Value`.
const PARSER_MAX_DEPTH: usize = 127;

/// A malformed inline control frame.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProtocolError {
    /// A DLE followed by neither DLE nor STX.
    #[error("invalid control prefix")]
    InvalidPrefix,
    /// The length header is not eight lowercase hex digits and a colon.
    #[error("invalid control header")]
    InvalidHeader,
    /// The declared payload length exceeds the limit.
    #[error("control payload too large")]
    PayloadTooLarge,
    /// The declared payload length splits a multi-byte character.
    #[error("invalid control payload length")]
    InvalidPayloadLength,
    /// The stream ended inside a frame.
    #[error("truncated control frame")]
    Truncated,
    /// The payload is not valid JSON.
    #[error("invalid control json")]
    InvalidJson,
    /// The payload is valid JSON but not an object.
    #[error("control payload must be an object")]
    NotAnObject,
    /// The payload nests deeper than the configured limit.
    #[error("control payload nests deeper than {0}")]
    TooDeep(usize),
    /// Undecoded input exceeds the buffer limit.
    #[error("control frame buffer overflow: {total} > {max}")]
    BufferOverflow {
        /// Bytes the buffer would have held.
        total: usize,
        /// The configured limit.
        max: usize,
    },
}

/// A decoded element of the inline stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Chunk {
    /// Terminal data, with DLE escapes undone.
    Data(String),
    /// A control payload. Numbers keep their source text, so `1` and `1.0`
    /// stay distinct.
    Control(Map<String, Value>),
    /// A control payload with half of a character in it, which reads as
    /// U+FFFD here: it is not what was sent, so it is not to be sent on.
    Garbled(Map<String, Value>),
}

impl Chunk {
    /// `"data"` or `"control"`.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Data(_) => "data",
            Self::Control(_) | Self::Garbled(_) => "control",
        }
    }
}

/// Callback invoked with an error code on every protocol error.
pub type ErrorHook = Box<dyn FnMut(&str) + Send>;

/// Decoder limits. A zero selects the default.
#[derive(Default)]
pub struct DecoderOptions {
    /// Bound on one control payload; capped at the protocol maximum of 1 MiB.
    pub max_control_payload_bytes: usize,
    /// Bound on the total undecoded buffer (default 10 MiB).
    pub max_buffer_bytes: usize,
    /// Bound on JSON nesting inside a frame (default 32, at most 127).
    pub max_frame_depth: usize,
    /// Invoked with `"control_frame_protocol_error"` on every protocol error.
    pub on_error: Option<ErrorHook>,
}

/// A complete frame and the input following it.
struct ParsedFrame<'a> {
    payload: Chunk,
    after: &'a str,
}

/// Incrementally decodes the inline DLE/STX stream.
pub struct Decoder {
    max_control_payload_bytes: usize,
    max_buffer_bytes: usize,
    max_frame_depth: usize,
    on_error: Option<ErrorHook>,
    buffered: String,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new(DecoderOptions::default())
    }
}

impl Decoder {
    /// Creates a decoder with the given limits.
    #[must_use]
    pub fn new(options: DecoderOptions) -> Self {
        let or_default = |value, default| if value == 0 { default } else { value };
        Self {
            max_control_payload_bytes: or_default(
                options.max_control_payload_bytes,
                MAX_CONTROL_PAYLOAD_BYTES,
            )
            .min(MAX_CONTROL_PAYLOAD_BYTES),
            max_buffer_bytes: or_default(options.max_buffer_bytes, DEFAULT_MAX_BUFFER_BYTES),
            max_frame_depth: or_default(options.max_frame_depth, DEFAULT_MAX_FRAME_DEPTH)
                .min(PARSER_MAX_DEPTH),
            on_error: options.on_error,
            buffered: String::new(),
        }
    }

    /// Decodes all complete events from `chunk` and buffers the rest.
    ///
    /// On error the buffer is discarded, along with any events decoded
    /// earlier in the same call.
    ///
    /// # Errors
    ///
    /// On a malformed frame, or when the buffer limit is exceeded.
    pub fn feed(&mut self, chunk: &str) -> Result<Vec<Chunk>, ProtocolError> {
        let total = self.buffered.len() + chunk.len();
        let result = if total > self.max_buffer_bytes {
            Err(ProtocolError::BufferOverflow {
                total,
                max: self.max_buffer_bytes,
            })
        } else {
            self.buffered.push_str(chunk);
            self.drain(false)
        };
        self.settle(result)
    }

    /// Decodes any remaining buffered data and rejects a truncated frame.
    ///
    /// # Errors
    ///
    /// When the buffer ends inside a frame or an escape.
    pub fn finish(&mut self) -> Result<Vec<Chunk>, ProtocolError> {
        let result = self.drain(true);
        self.settle(result)
    }

    /// Clears the buffer and fires the hook when `result` is an error.
    fn settle(
        &mut self,
        result: Result<Vec<Chunk>, ProtocolError>,
    ) -> Result<Vec<Chunk>, ProtocolError> {
        if result.is_err() {
            self.buffered.clear();
            if let Some(hook) = &mut self.on_error {
                hook("control_frame_protocol_error");
            }
        }
        result
    }

    fn drain(&mut self, last: bool) -> Result<Vec<Chunk>, ProtocolError> {
        let mut events = Vec::new();
        let mut data = String::new();
        let mut rest = self.buffered.as_str();

        loop {
            let (plain, tail) = rest.find(DLE).map_or((rest, ""), |at| rest.split_at(at));
            data.push_str(plain);
            rest = tail;
            if rest.is_empty() {
                break;
            }
            if let Some(after) = rest.strip_prefix("\u{10}\u{10}") {
                data.push_str(DLE);
                rest = after;
                continue;
            }
            let parsed = if rest == DLE {
                None
            } else if rest.starts_with("\u{10}\u{2}") {
                if !data.is_empty() {
                    events.push(Chunk::Data(std::mem::take(&mut data)));
                }
                self.try_parse_frame(rest)?
            } else {
                return Err(ProtocolError::InvalidPrefix);
            };
            match parsed {
                Some(frame) => {
                    events.push(frame.payload);
                    rest = frame.after;
                }
                None if last => return Err(ProtocolError::Truncated),
                None => break,
            }
        }

        if !data.is_empty() {
            events.push(Chunk::Data(data));
        }
        let consumed = self.buffered.len() - rest.len();
        self.buffered.drain(..consumed);
        Ok(events)
    }

    /// Parses the frame opening `buf`; `None` when more input is needed.
    fn try_parse_frame<'a>(&self, buf: &'a str) -> Result<Option<ParsedFrame<'a>>, ProtocolError> {
        let Some((header, body)) = buf.as_bytes().split_first_chunk() else {
            return Ok(None);
        };
        let declared = parse_header(header).ok_or(ProtocolError::InvalidHeader)?;
        if declared > self.max_control_payload_bytes {
            return Err(ProtocolError::PayloadTooLarge);
        }
        if declared > body.len() {
            return Ok(None);
        }
        // The header is ASCII, so only the payload's end can fall inside a
        // character.
        let (raw, after) = buf
            .split_at_checked(header.len())
            .and_then(|(_, body)| body.split_at_checked(declared))
            .ok_or(ProtocolError::InvalidPayloadLength)?;
        let payload = self.parse_payload(raw)?;
        let payload = if has_lone_surrogate(raw) {
            Chunk::Garbled(payload)
        } else {
            Chunk::Control(payload)
        };
        Ok(Some(ParsedFrame { payload, after }))
    }

    fn parse_payload(&self, raw: &str) -> Result<Map<String, Value>, ProtocolError> {
        if bracket_depth(raw) > PARSER_MAX_DEPTH {
            // Too deep to build a Value. Validating without building one is
            // iterative, so malformed and merely-too-deep stay distinct.
            serde_json::from_str::<IgnoredAny>(&replace_lone_surrogates(raw))
                .map_err(|_| ProtocolError::InvalidJson)?;
            return Err(if raw.trim_start().starts_with('{') {
                ProtocolError::TooDeep(self.max_frame_depth)
            } else {
                ProtocolError::NotAnObject
            });
        }
        match loads(raw).map_err(|_| ProtocolError::InvalidJson)? {
            Value::Object(map) => {
                check_values(&map, self.max_frame_depth)?;
                Ok(map)
            }
            _ => Err(ProtocolError::NotAnObject),
        }
    }
}

/// Refuses a payload nested deeper than `max_depth`, itself included, or
/// holding a number that reads as infinite, which no peer could be sent again.
/// Walks in the reference's order, so that one with both gets the same answer.
fn check_values(payload: &Map<String, Value>, max_depth: usize) -> Result<(), ProtocolError> {
    // Whole numbers have no largest one.
    let infinite = |number: &Number| {
        number.as_f64().is_none_or(f64::is_infinite) && number.to_string().contains(['.', 'e', 'E'])
    };
    let mut waiting: Vec<(Vec<&Value>, usize)> = vec![(payload.values().collect(), 1)];
    while let Some((children, depth)) = waiting.pop() {
        if depth > max_depth {
            return Err(ProtocolError::TooDeep(max_depth));
        }
        for child in children {
            match child {
                Value::Object(map) => waiting.push((map.values().collect(), depth + 1)),
                Value::Array(items) => waiting.push((items.iter().collect(), depth + 1)),
                Value::Number(number) if infinite(number) => {
                    return Err(ProtocolError::InvalidJson)
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Deepest run of open brackets outside strings, without parsing.
fn bracket_depth(raw: &str) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for b in raw.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}
