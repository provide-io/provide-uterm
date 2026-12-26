// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a tunnel agent's binary message means to the server.

use serde_json::{Map, Value};

use crate::controlchannel::{encode_control_frame, Decoder};
use crate::pycompat::{has_lone_surrogate, loads};
use crate::server::ws_worker::snapshot;
use crate::tunnelclient::{decode_control, decode_frame, CHANNEL_HTTP};

/// The types an agent may put on the HTTP channel start with this. Its
/// messages reach browsers as control frames, so a free choice of type would
/// let it forge the server's own, such as `hijack_state`.
const HTTP_TYPE_PREFIX: &str = "http";

/// A message of a tunnel agent, read. Nothing in it is trusted yet.
#[derive(Debug, Clone, PartialEq)]
pub enum TunnelMessage {
    /// The agent opened a terminal. `hijack` is what it says of who may type:
    /// `Some(true)` for the holder of the lease only, `None` for a mode there
    /// is not.
    Open {
        /// Whether typing needs the lease.
        hijack: Option<bool>,
    },
    /// The agent's screen: a `snapshot` frame's payload.
    Snapshot(Map<String, Value>),
    /// An HTTP inspection message, tagged with its channel.
    Http(Map<String, Value>),
    /// Terminal output of a channel, which may end inside a character.
    Output {
        /// The channel it came on.
        channel: u8,
        /// What the terminal said.
        data: Vec<u8>,
    },
    /// The end of a channel.
    End(u8),
    /// A control message the server only takes note of, by type.
    Note(&'static str),
    /// A message that says nothing, or not in a way that can be read.
    Unusable(&'static str),
}

impl TunnelMessage {
    /// Reads a message; `now` stamps a screen that carries no time.
    #[must_use]
    pub fn parse(data: &[u8], now: f64) -> Self {
        let Ok(frame) = decode_frame(data) else {
            return Self::Unusable("tunnel_short_frame");
        };
        if frame.is_control() {
            return match decode_control(&frame.payload) {
                Ok(message) => {
                    let text = String::from_utf8_lossy(&frame.payload);
                    control(&message, now, has_lone_surrogate(&text))
                }
                Err(_) => Self::Unusable("tunnel_bad_control"),
            };
        }
        if frame.is_eof() {
            return Self::End(frame.channel);
        }
        if frame.channel == CHANNEL_HTTP {
            return http(&frame.payload);
        }
        if frame.payload.is_empty() {
            return Self::Unusable("tunnel_empty_frame");
        }
        Self::Output {
            channel: frame.channel,
            data: frame.payload.clone(),
        }
    }
}

fn control(message: &Map<String, Value>, now: f64, garbled: bool) -> TunnelMessage {
    match message.get("type").and_then(Value::as_str) {
        Some("open") => TunnelMessage::Open {
            hijack: match message.get("input_mode").map(Value::as_str) {
                None | Some(Some("open")) => Some(false),
                Some(Some("hijack")) => Some(true),
                Some(_) => None,
            },
        },
        Some("snapshot") if garbled => TunnelMessage::Unusable("tunnel_bad_snapshot"),
        Some("snapshot") => snapshot(message, now).map_or_else(
            |_| TunnelMessage::Unusable("tunnel_bad_snapshot"),
            TunnelMessage::Snapshot,
        ),
        Some("resize") => TunnelMessage::Note("tunnel_resize"),
        Some("close") => TunnelMessage::Note("tunnel_close"),
        _ => TunnelMessage::Note("tunnel_unknown_control"),
    }
}

/// The message as it goes to the viewers. One they could not read is refused:
/// it would end their connections.
pub(super) fn http(payload: &[u8]) -> TunnelMessage {
    let text = std::str::from_utf8(payload).ok();
    let Some(Value::Object(mut message)) = text.and_then(|text| loads(text).ok()) else {
        return TunnelMessage::Unusable("tunnel_bad_http_frame");
    };
    let allowed = message.get("type").is_none_or(|kind| {
        kind.as_str()
            .is_some_and(|kind| kind.starts_with(HTTP_TYPE_PREFIX))
    });
    if !allowed {
        return TunnelMessage::Unusable("tunnel_bad_http_type");
    }
    message.insert("_channel".to_owned(), "http".into());
    let sent = Decoder::default().feed(&encode_control_frame(&message));
    if text.is_some_and(has_lone_surrogate) || sent.is_err() {
        return TunnelMessage::Unusable("tunnel_unreadable_http_message");
    }
    TunnelMessage::Http(message)
}
