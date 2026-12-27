// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The control frames a gateway exchanges with its upstream.

use std::fmt;

use serde_json::{json, Value};

use crate::client::wsconn::parse_ws_url;
use crate::colors::ColorMode;
use crate::controlchannel::{encode_control_frame, Chunk, Decoder, DecoderOptions, ProtocolError};
use crate::ctrlmsg::{make_resume, CtrlMsgError};
use crate::screen::encode_cp437;

/// Longest resume token kept.
const MAX_TOKEN_BYTES: usize = 8 * 1024;
/// Longest redirect target followed.
const MAX_REDIRECT_BYTES: usize = 8 * 1024;

/// How the text of an upstream TEXT frame becomes terminal bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextEncoding {
    /// The upstream is byte-transparent: each code point is a byte value.
    #[default]
    Latin1,
    /// The upstream sends real text and the client's terminal shows CP437.
    Cp437,
    /// The upstream sends real text and the client's terminal shows UTF-8.
    Utf8,
}

impl TextEncoding {
    /// Encodes `text`, with `?` for what the encoding cannot express.
    #[must_use]
    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Latin1 => crate::controlchannel::channel_str_to_bytes(text),
            Self::Cp437 => encode_cp437(text),
            Self::Utf8 => text.as_bytes().to_vec(),
        }
    }
}

/// What a resumed session is claimed with. Whoever holds it has the session, so
/// `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct ResumeToken {
    token: String,
    player_id: Option<i64>,
}

impl fmt::Debug for ResumeToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResumeToken")
            .field("player_id", &self.player_id)
            .finish_non_exhaustive()
    }
}

impl ResumeToken {
    /// `None` when `token` is empty or longer than any real token.
    #[must_use]
    pub fn new(token: &str, player_id: Option<i64>) -> Option<Self> {
        if token.is_empty() || token.len() > MAX_TOKEN_BYTES {
            return None;
        }
        Some(Self {
            token: token.to_owned(),
            player_id,
        })
    }

    /// The secret itself.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The player the token belongs to, when the server keys tokens by player.
    #[must_use]
    pub fn player_id(&self) -> Option<i64> {
        self.player_id
    }

    pub(super) fn resume_frame(&self) -> Result<String, CtrlMsgError> {
        Ok(encode_control_frame(&make_resume(
            &self.token,
            self.player_id,
        )?))
    }
}

/// One thing the upstream sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamEvent {
    /// Terminal output.
    Data(Vec<u8>),
    /// A token to resume this session with.
    Token(ResumeToken),
    /// The session was resumed.
    ResumeOk,
    /// The held token is no longer good.
    ResumeFailed,
    /// Continue at this path, see [`apply_redirect`].
    Redirect(String),
}

/// Decodes the upstream's TEXT messages. Control frames that are not the
/// gateway's business are dropped.
pub struct UpstreamDecoder {
    decoder: Decoder,
    encoding: TextEncoding,
}

impl UpstreamDecoder {
    /// A decoder for one WebSocket.
    #[must_use]
    pub fn new(encoding: TextEncoding) -> Self {
        Self {
            decoder: Decoder::new(DecoderOptions::default()),
            encoding,
        }
    }

    /// Decodes one message.
    ///
    /// # Errors
    ///
    /// When the control stream is malformed; the decoder stays usable.
    pub fn feed(&mut self, message: &str) -> Result<Vec<UpstreamEvent>, ProtocolError> {
        let chunks = self.decoder.feed(message)?;
        Ok(chunks
            .into_iter()
            .filter_map(|chunk| match chunk {
                Chunk::Data(text) => Some(UpstreamEvent::Data(self.encoding.encode(&text))),
                Chunk::Control(frame) | Chunk::Garbled(frame) => control_event(&frame),
            })
            .collect())
    }
}

fn control_event(frame: &serde_json::Map<String, Value>) -> Option<UpstreamEvent> {
    match frame.get("type")?.as_str()? {
        "session_token" => {
            let player_id = frame.get("player_id").and_then(Value::as_i64);
            let token = match frame.get("token")? {
                Value::String(token) => ResumeToken::new(token, player_id),
                Value::Number(token) => ResumeToken::new(&token.to_string(), player_id),
                _ => None,
            };
            token.map(UpstreamEvent::Token)
        }
        "resume_ok" => Some(UpstreamEvent::ResumeOk),
        "resume_failed" => Some(UpstreamEvent::ResumeFailed),
        "redirect" => {
            let path = frame.get("path")?.as_str()?;
            // An empty path is no redirect.
            (!path.is_empty()).then(|| UpstreamEvent::Redirect(path.to_owned()))
        }
        _ => None,
    }
}

/// Tells the upstream that this gateway follows redirects. Transport
/// capabilities only, never those of an application.
pub(super) fn hello_frame() -> String {
    let hello = json!({"type": "hello", "v": 1, "features": ["supports_redirect"]});
    hello
        .as_object()
        .map(encode_control_frame)
        .unwrap_or_default()
}

/// The URL a redirect leads to: the origin of `current` with the path and query
/// of `path`.
///
/// `None` for anything that is not an absolute path on the same origin, or that
/// makes no valid URL.
#[must_use]
pub fn apply_redirect(current: &str, path: &str) -> Option<String> {
    if path.len() > MAX_REDIRECT_BYTES
        || !path.starts_with('/')
        || path.starts_with("//")
        || path.contains("://")
        || path.contains(char::is_control)
    {
        return None;
    }
    let (scheme, rest) = current.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let target = format!("{scheme}://{authority}{path}");
    let parsed = parse_ws_url(&target).ok()?;
    (parsed.authority()?.as_str() == authority).then_some(target)
}

/// Adds the palette to the upstream URL as `?colormode=`.
pub(super) fn append_colormode(url: &str, mode: Option<ColorMode>) -> String {
    let name = match mode {
        None => return url.to_owned(),
        Some(ColorMode::Passthrough) => "passthrough",
        Some(ColorMode::Mode256) => "256",
        Some(ColorMode::Mode16) => "16",
    };
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}colormode={name}")
}

/// Turns bare `\n` into `\r\n`.
pub(super) fn normalize_crlf(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut previous = 0;
    for &byte in raw {
        if byte == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(byte);
        previous = byte;
    }
    out
}
