// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The inline control-channel WebSocket client.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use reqwest::header::HeaderMap;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message};
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::{error_chain, timeout_in_range, warn, wsconn, WsConnectError};
use crate::controlchannel::{
    encode_control_frame, encode_terminal_data, Chunk, Decoder, ProtocolError,
};
use crate::defaults;
use crate::wsalive::Alive;

const LOGGER: &str = "uterm.client.control_ws";

/// Largest inbound message accepted when none is configured.
pub const DEFAULT_WS_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// Largest configurable inbound message: what the frame decoder buffers.
const MAX_WS_MESSAGE_BYTES: usize = 10 * 1024 * 1024;
/// Bound on writing one message, so a peer that stops reading is an error.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(defaults::WS_CLOSE_TIMEOUT);
/// Longest close reason a control frame can carry.
const MAX_CLOSE_REASON_BYTES: usize = 123;

/// Which end of the control channel a socket is.
///
/// The same terminal bytes are `input` to a worker and `term` to a browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsRole {
    /// Reads what the session prints.
    Browser,
    /// Reads what somebody types.
    Worker,
}

impl WsRole {
    /// The role a server URL implies: `/ws/worker/` is a worker.
    #[must_use]
    pub fn infer(url: &str) -> Self {
        if url.contains("/ws/worker/") {
            Self::Worker
        } else {
            Self::Browser
        }
    }

    /// The `type` this role sees on terminal data.
    #[must_use]
    pub fn data_type(self) -> &'static str {
        match self {
            Self::Browser => "term",
            Self::Worker => "input",
        }
    }
}

/// Why a control-channel operation failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ControlWsError {
    /// The connection could not be opened.
    #[error("control-ws dial: {0}")]
    Connect(#[from] WsConnectError),
    /// A parameter is out of range.
    #[error("invalid {0}")]
    InvalidParameter(&'static str),
    /// The peer closed the connection.
    #[error("connection closed (code {code:?}, reason {reason:?})")]
    Closed {
        /// The close code, when the peer sent one.
        code: Option<u16>,
        /// The close reason, chosen by the peer.
        reason: String,
    },
    /// The operation did not finish in time.
    #[error("WebSocket operation timed out")]
    Timeout,
    /// Reading or writing failed.
    #[error("{0}")]
    Transport(String),
    /// The peer broke the inline control framing.
    #[error("invalid control channel: {0}")]
    Protocol(#[from] ProtocolError),
    /// The control channel is text only.
    #[error("expected text WebSocket payload, got binary")]
    UnexpectedBinary,
    /// A JSON object sent as text would be typed into the terminal.
    #[error("bare JSON control strings are not accepted; use send_frame() or send_json()")]
    BareJson,
    /// The `data` of a terminal frame is neither text nor a number.
    #[error("terminal data must be a string or a number")]
    InvalidData,
}

/// Encodes one logical frame: `input` and `term` frames become terminal data,
/// everything else a DLE/STX control frame.
///
/// # Errors
///
/// [`ControlWsError::InvalidData`] when a terminal frame's `data` is neither a
/// string nor a number. The reference stringifies anything, which types
/// `None` or `{'a': 1}` into a shell.
pub fn encode_logical_frame(payload: &Map<String, Value>) -> Result<String, ControlWsError> {
    if !matches!(
        payload.get("type").and_then(Value::as_str),
        Some("input" | "term")
    ) {
        return Ok(encode_control_frame(payload));
    }
    match payload.get("data") {
        None => Ok(String::new()),
        Some(Value::String(text)) => Ok(encode_terminal_data(text)),
        Some(Value::Number(number)) => Ok(encode_terminal_data(&number.to_string())),
        Some(_) => Err(ControlWsError::InvalidData),
    }
}

/// Maps the inline stream back to logical frames, incrementally.
pub struct LogicalFrameDecoder {
    role: WsRole,
    decoder: Decoder,
}

impl LogicalFrameDecoder {
    /// A decoder that names terminal data for `role`.
    #[must_use]
    pub fn new(role: WsRole) -> Self {
        Self {
            role,
            decoder: Decoder::default(),
        }
    }

    /// Decodes the frames `raw` completes and buffers the rest.
    ///
    /// # Errors
    ///
    /// When the stream breaks the framing or its limits.
    pub fn feed(&mut self, raw: &str) -> Result<Vec<Map<String, Value>>, ProtocolError> {
        let chunks = self.decoder.feed(raw)?;
        Ok(self.frames(chunks))
    }

    /// Decodes what is left.
    ///
    /// # Errors
    ///
    /// When the stream ends inside a frame.
    pub fn finish(&mut self) -> Result<Vec<Map<String, Value>>, ProtocolError> {
        let chunks = self.decoder.finish()?;
        Ok(self.frames(chunks))
    }

    fn frames(&self, chunks: Vec<Chunk>) -> Vec<Map<String, Value>> {
        chunks
            .into_iter()
            .map(|chunk| match chunk {
                Chunk::Control(payload) | Chunk::Garbled(payload) => payload,
                Chunk::Data(data) => Map::from_iter([
                    ("type".to_owned(), self.role.data_type().into()),
                    ("data".to_owned(), data.into()),
                ]),
            })
            .collect()
    }
}

/// Options for [`ControlWsClient::connect`].
#[derive(Debug, Clone)]
pub struct DialOptions {
    /// Overrides the role the URL implies.
    pub role: Option<WsRole>,
    /// Extra handshake headers, such as `Authorization`.
    pub headers: HeaderMap,
    /// Bound on the TCP, TLS and WebSocket handshakes together.
    pub open_timeout: Duration,
    /// Largest inbound message to accept.
    pub max_message_bytes: usize,
}

impl Default for DialOptions {
    fn default() -> Self {
        Self {
            role: None,
            headers: HeaderMap::new(),
            open_timeout: Duration::from_secs_f64(defaults::WS_OPEN_TIMEOUT),
            max_message_bytes: DEFAULT_WS_MESSAGE_BYTES,
        }
    }
}

struct Reader<S> {
    stream: SplitStream<Alive<WebSocketStream<S>>>,
    decoder: LogicalFrameDecoder,
    pending: VecDeque<Map<String, Value>>,
}

/// A control-channel WebSocket that only ever sends framed payloads.
///
/// Reading and writing lock separately, so one task can wait in
/// [`recv_frame`](Self::recv_frame) while another sends. Dropping a pending
/// receive loses nothing.
pub struct ControlWsClient<S = MaybeTlsStream<TcpStream>> {
    writer: Mutex<SplitSink<Alive<WebSocketStream<S>>, Message>>,
    reader: Mutex<Reader<S>>,
}

impl<S> fmt::Debug for ControlWsClient<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlWsClient").finish_non_exhaustive()
    }
}

impl ControlWsClient {
    /// Connects to a control-channel endpoint, a `ws://` or `wss://` URL.
    ///
    /// # Errors
    ///
    /// [`ControlWsError::Connect`] when the URL is unusable or the handshake
    /// fails, [`ControlWsError::InvalidParameter`] for an option out of range.
    pub async fn connect(url: &str, options: &DialOptions) -> Result<Self, ControlWsError> {
        if !timeout_in_range(options.open_timeout) {
            return Err(ControlWsError::InvalidParameter("open_timeout"));
        }
        if !(1..=MAX_WS_MESSAGE_BYTES).contains(&options.max_message_bytes) {
            return Err(ControlWsError::InvalidParameter("max_message_bytes"));
        }
        let uri = wsconn::parse_ws_url(url)?;
        let stream = wsconn::connect(
            &uri,
            &options.headers,
            options.open_timeout,
            options.max_message_bytes,
        )
        .await
        .inspect_err(|error| {
            warn(
                LOGGER,
                "ControlWsClient dial failed",
                [
                    ("path", uri.path().into()),
                    ("error", error.to_string().into()),
                ],
            );
        })?;
        let role = options.role.unwrap_or_else(|| WsRole::infer(uri.path()));
        Ok(Self::from_stream(stream, role))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> ControlWsClient<S> {
    /// Wraps an open WebSocket, whose own configuration bounds messages.
    #[must_use]
    pub fn from_stream(stream: WebSocketStream<S>, role: WsRole) -> Self {
        let (sink, stream) = Alive::new(stream).split();
        Self {
            writer: Mutex::new(sink),
            reader: Mutex::new(Reader {
                stream,
                decoder: LogicalFrameDecoder::new(role),
                pending: VecDeque::new(),
            }),
        }
    }

    async fn write(&self, message: Message) -> Result<(), ControlWsError> {
        let write = async { self.writer.lock().await.send(message).await };
        timeout(WRITE_TIMEOUT, write)
            .await
            .map_err(|_| ControlWsError::Timeout)?
            .map_err(|error| transport_error(&error))
    }

    /// Encodes `payload` and sends it as one text message.
    ///
    /// # Errors
    ///
    /// When the payload cannot be encoded or the write fails.
    pub async fn send_frame(&self, payload: &Map<String, Value>) -> Result<(), ControlWsError> {
        let encoded = encode_logical_frame(payload)?;
        self.write(Message::text(encoded)).await
    }

    /// The reference's `send_json`: the same as [`send_frame`](Self::send_frame).
    ///
    /// # Errors
    ///
    /// As [`send_frame`](Self::send_frame).
    pub async fn send_json(&self, payload: &Map<String, Value>) -> Result<(), ControlWsError> {
        self.send_frame(payload).await
    }

    /// Sends text verbatim, refusing a JSON object.
    ///
    /// # Errors
    ///
    /// [`ControlWsError::BareJson`] for a JSON object, or when the write fails.
    pub async fn send(&self, data: &str) -> Result<(), ControlWsError> {
        if is_bare_json_object(data) {
            return Err(ControlWsError::BareJson);
        }
        self.write(Message::text(data)).await
    }

    /// Sends bytes verbatim as one binary message.
    ///
    /// # Errors
    ///
    /// When the write fails.
    pub async fn send_bytes(&self, data: Vec<u8>) -> Result<(), ControlWsError> {
        self.write(Message::binary(data)).await
    }

    /// Waits for the next logical frame. Bound the wait with
    /// [`recv_frame_timeout`](Self::recv_frame_timeout).
    ///
    /// # Errors
    ///
    /// When the connection ends, or the peer sends a binary message or breaks
    /// the framing.
    pub async fn recv_frame(&self) -> Result<Map<String, Value>, ControlWsError> {
        let mut reader = self.reader.lock().await;
        loop {
            if let Some(frame) = reader.pending.pop_front() {
                return Ok(frame);
            }
            match reader.stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    let frames = reader.decoder.feed(text.as_str())?;
                    reader.pending.extend(frames);
                }
                Some(Ok(Message::Binary(_))) => return Err(ControlWsError::UnexpectedBinary),
                Some(Ok(Message::Close(frame))) => return Err(closed(frame.as_ref())),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(transport_error(&error)),
                None => return Err(closed(None)),
            }
        }
    }

    /// As [`recv_frame`](Self::recv_frame), giving up after `wait`.
    ///
    /// # Errors
    ///
    /// [`ControlWsError::Timeout`], after which receiving can continue.
    pub async fn recv_frame_timeout(
        &self,
        wait: Duration,
    ) -> Result<Map<String, Value>, ControlWsError> {
        timeout(wait, self.recv_frame())
            .await
            .unwrap_or(Err(ControlWsError::Timeout))
    }

    /// The reference's `receive_json`: the same as [`recv_frame`](Self::recv_frame).
    ///
    /// # Errors
    ///
    /// As [`recv_frame`](Self::recv_frame).
    pub async fn receive_json(&self) -> Result<Map<String, Value>, ControlWsError> {
        self.recv_frame().await
    }

    /// Sends a close frame and discards what is still inbound until the peer
    /// answers, for at most ten seconds. An already closed connection is fine.
    ///
    /// # Errors
    ///
    /// When the code or reason cannot be sent, or the write fails.
    pub async fn close(&self, code: u16, reason: &str) -> Result<(), ControlWsError> {
        if !(1000..5000).contains(&code) || matches!(code, 1004..=1006 | 1015) {
            return Err(ControlWsError::InvalidParameter("close code"));
        }
        if reason.len() > MAX_CLOSE_REASON_BYTES {
            return Err(ControlWsError::InvalidParameter("close reason"));
        }
        let frame = CloseFrame {
            code: code.into(),
            reason: reason.into(),
        };
        let handshake = async {
            let sent = self
                .writer
                .lock()
                .await
                .send(Message::Close(Some(frame)))
                .await;
            if let Err(error) = sent {
                return match error {
                    WsError::ConnectionClosed
                    | WsError::AlreadyClosed
                    | WsError::Protocol(_)
                    | WsError::Io(_) => Ok(()),
                    other => Err(transport_error(&other)),
                };
            }
            // Another task reading will see the peer's answer itself.
            if let Ok(mut reader) = self.reader.try_lock() {
                while let Some(Ok(_)) = reader.stream.next().await {}
            }
            Ok(())
        };
        // A peer that never answers does not keep the caller.
        timeout(CLOSE_TIMEOUT, handshake).await.unwrap_or(Ok(()))
    }
}

fn is_bare_json_object(data: &str) -> bool {
    data.trim_start().starts_with('{')
        && serde_json::from_str::<serde::de::IgnoredAny>(&crate::pycompat::replace_lone_surrogates(
            data,
        ))
        .is_ok()
}

fn closed(frame: Option<&CloseFrame>) -> ControlWsError {
    ControlWsError::Closed {
        code: frame.map(|f| f.code.into()),
        reason: frame.map(|f| f.reason.to_string()).unwrap_or_default(),
    }
}

fn transport_error(error: &WsError) -> ControlWsError {
    match error {
        WsError::ConnectionClosed | WsError::AlreadyClosed => closed(None),
        other => ControlWsError::Transport(error_chain(other)),
    }
}
