// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Stream adapters over a server-side WebSocket (port of the Python
//! `transports/websocket.py`), so a session handler written against a byte
//! stream runs unchanged over a WebSocket.

use std::future::Future;

use super::error::TransportError;
use super::options::TextEncoding;
use super::utf8::Utf8Decoder;

/// Most bytes one [`WebSocketStreamReader::read`] returns.
pub const MAX_READ_BYTES: usize = 1024 * 1024;
/// Bound on bytes written and not yet flushed.
pub const MAX_PENDING_WRITE_BYTES: usize = 1024 * 1024;

/// The receiving side of a WebSocket.
pub trait TextSource: Send {
    /// The next text message, or `None` once the peer has disconnected. Must
    /// be cancel-safe.
    fn receive_text(&mut self) -> impl Future<Output = Option<String>> + Send;
}

/// The sending side of a WebSocket.
pub trait TextSink: Send {
    /// Sends one text message; `false` once the peer has disconnected.
    fn send_text(&mut self, text: String) -> impl Future<Output = bool> + Send;

    /// The peer's address, if known.
    fn peer(&self) -> Option<(String, u16)>;
}

/// Reads a WebSocket's text messages as a stream of bytes.
#[derive(Debug)]
pub struct WebSocketStreamReader<S> {
    source: S,
    buffer: Vec<u8>,
    encoding: TextEncoding,
    closed: bool,
}

impl<S: TextSource> WebSocketStreamReader<S> {
    /// A reader encoding text messages as UTF-8.
    pub fn new(source: S) -> Self {
        Self::with_encoding(source, TextEncoding::Utf8)
    }

    /// A reader with an explicit text encoding.
    pub fn with_encoding(source: S, encoding: TextEncoding) -> Self {
        Self {
            source,
            buffer: Vec::new(),
            encoding,
            closed: false,
        }
    }

    /// Whether the peer has disconnected.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Returns `n` bytes, waiting for as many messages as that takes, or what
    /// is left once the peer has disconnected, then nothing. `n` is capped at
    /// [`MAX_READ_BYTES`]. Cancel-safe.
    pub async fn read(&mut self, n: usize) -> Vec<u8> {
        let n = n.min(MAX_READ_BYTES);
        while !self.closed && self.buffer.len() < n {
            match self.source.receive_text().await {
                Some(text) => self.buffer.extend(self.encoding.encode(&text)),
                None => self.closed = true,
            }
        }
        let rest = self.buffer.split_off(n.min(self.buffer.len()));
        std::mem::replace(&mut self.buffer, rest)
    }
}

/// Writes a stream of bytes as a WebSocket's text messages.
#[derive(Debug)]
pub struct WebSocketStreamWriter<S> {
    sink: S,
    pending: Vec<u8>,
    /// Persists across flushes: a caller may write and drain once per
    /// transport read, and a multi-byte character can straddle two of them.
    /// Decoding each flush on its own would corrupt it.
    decoder: Utf8Decoder,
    closed: bool,
}

impl<S: TextSink> WebSocketStreamWriter<S> {
    /// A writer over `sink`.
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            pending: Vec::new(),
            decoder: Utf8Decoder::default(),
            closed: false,
        }
    }

    /// Queues `data`. A closed writer discards it.
    ///
    /// # Errors
    /// [`TransportError::BufferFull`] past [`MAX_PENDING_WRITE_BYTES`]:
    /// nothing was queued, and [`WebSocketStreamWriter::drain`] must run.
    pub fn write(&mut self, data: &[u8]) -> Result<(), TransportError> {
        if self.closed {
            return Ok(());
        }
        if self.pending.len().saturating_add(data.len()) > MAX_PENDING_WRITE_BYTES {
            return Err(TransportError::BufferFull {
                limit: MAX_PENDING_WRITE_BYTES,
            });
        }
        self.pending.extend_from_slice(data);
        Ok(())
    }

    /// Sends what is queued as one text message, holding back a trailing
    /// incomplete character. Sends nothing if that leaves no text.
    pub async fn drain(&mut self) {
        if self.closed || self.pending.is_empty() {
            return;
        }
        let text = self.decoder.decode(&std::mem::take(&mut self.pending));
        if !text.is_empty() && !self.sink.send_text(text).await {
            self.closed = true;
        }
    }

    /// The peer's address, if known.
    pub fn peer(&self) -> Option<(String, u16)> {
        self.sink.peer()
    }

    /// Whether the writer was closed, or its peer disconnected.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Stops accepting data. The WebSocket itself belongs to its endpoint.
    pub fn close(&mut self) {
        self.closed = true;
    }
}

#[cfg(test)]
#[path = "tests/stream.rs"]
mod tests;
