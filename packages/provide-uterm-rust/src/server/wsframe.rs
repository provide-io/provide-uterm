// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Messages as WebSocket payloads and back.

use serde_json::{Map, Value};

use crate::controlchannel::{encode_control_frame, Chunk, Decoder, DecoderOptions, ProtocolError};
use crate::frames::{Frame, FrameError};
use crate::hub::{encode_browser_frame, encode_worker_frame};

/// Encodes a message: `term` and `input` as terminal data, anything else as a
/// control frame.
#[must_use]
pub fn encode_message(message: &Map<String, Value>) -> String {
    let terminal = matches!(
        message.get("type").and_then(Value::as_str),
        Some("input" | "term")
    );
    if terminal && message.get("data") == Some(&Value::Null) {
        // `str(None)` in the reference. The hub's own encoder writes nothing.
        return "None".to_owned();
    }
    if message.get("type").and_then(Value::as_str) == Some("input") {
        encode_worker_frame(message)
    } else {
        encode_browser_frame(message)
    }
}

/// Encodes a typed frame as a control frame.
///
/// # Errors
///
/// When the frame does not serialise.
pub fn encode_typed(frame: &dyn Frame) -> Result<String, FrameError> {
    frame
        .to_payload()
        .map(|payload| encode_control_frame(&payload))
}

/// Splits what a peer sends into terminal data and control frames.
///
/// A payload that is not UTF-8 text goes through
/// [`WsMessage::into_channel_text`](super::WsMessage::into_channel_text) first.
/// Nothing larger than `max_message_bytes` is ever buffered; after an error the
/// stream has lost its framing and the connection must be closed.
pub struct FrameReader(Decoder);

impl std::fmt::Debug for FrameReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameReader").finish_non_exhaustive()
    }
}

impl FrameReader {
    /// A reader for messages of at most `max_message_bytes`
    /// ([`TermHub::max_ws_message_bytes`](crate::hub::TermHub::max_ws_message_bytes)).
    #[must_use]
    pub fn new(max_message_bytes: usize) -> Self {
        let max = max_message_bytes.max(1);
        Self(Decoder::new(DecoderOptions {
            max_control_payload_bytes: max,
            // The start of a frame from one message and all of the next.
            max_buffer_bytes: max.saturating_mul(2),
            ..DecoderOptions::default()
        }))
    }

    /// What `message` completes.
    ///
    /// # Errors
    ///
    /// When the framing is broken or a limit is passed.
    pub fn read(&mut self, message: &str) -> Result<Vec<Chunk>, ProtocolError> {
        self.0.feed(message)
    }
}
