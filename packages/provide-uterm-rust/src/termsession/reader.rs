// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The background reader: transport to watchers to emulator.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::time::Duration;

use super::{lock, Shared, WatchEvent, LOGGER};
use crate::controlchannel::{Chunk, Decoder, DecoderOptions};
use crate::emulator::Encoding;
use crate::screen::{decode_cp437, encode_cp437, Utf8Decoder};
use crate::transports::{CloseInitiator, TransportClose, TransportError};

const READ_BYTES: usize = 4096;
const READ_TIMEOUT: Duration = Duration::from_millis(500);

/// Reads until the connection ends, and records how it did.
pub(super) async fn run(shared: Arc<Shared>) {
    let frames = shared
        .options
        .control_frames
        .then(|| FrameSplitter::new(shared.options.receive_encoding));
    let mut stream = SessionStream {
        shared: &shared,
        frames,
        utf8: Utf8Decoder::default(),
    };
    loop {
        match shared.transport.receive(READ_BYTES, READ_TIMEOUT).await {
            Ok(data) => stream.receive(data),
            Err(error) => {
                // Flush before reporting the disconnect to readers.
                drop(stream);
                shared.link.send_modify(|link| {
                    // Otherwise this side is closing, and has recorded so.
                    if std::mem::take(&mut link.connected) {
                        link.close = Some(close_of(&error));
                    }
                });
                return;
            }
        }
        // A transport that always has something ready must not starve others.
        tokio::task::yield_now().await;
    }
}

struct SessionStream<'a> {
    shared: &'a Shared,
    frames: Option<FrameSplitter>,
    utf8: Utf8Decoder,
}

impl SessionStream<'_> {
    fn receive(&mut self, data: Vec<u8>) {
        let output = match &mut self.frames {
            Some(frames) => frames.split(self.shared, &data),
            None => data,
        };
        if !output.is_empty() {
            let text = match self.shared.options.receive_encoding {
                Encoding::Cp437 => decode_cp437(&output),
                Encoding::Utf8 => self.utf8.decode(&output),
            };
            self.shared.take_output(&output, &text);
        }
    }
}

// Local close aborts the reader task, so both exit paths finish here.
impl Drop for SessionStream<'_> {
    fn drop(&mut self) {
        if let Some(frames) = &mut self.frames {
            let tail = frames.utf8.finish();
            if !tail.is_empty() {
                self.receive(tail.as_bytes().to_vec());
            }
        }
        let tail = self.utf8.finish();
        if !tail.is_empty() {
            self.shared.take_output(&[], tail);
        }
    }
}

fn close_of(error: &TransportError) -> TransportClose {
    match error {
        TransportError::Closed(closed) => closed.close.clone(),
        other => TransportClose::new(CloseInitiator::Unknown).with_detail(other.to_string()),
    }
}

/// Calls a watcher, whose panic must not end the reader.
fn guarded(call: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(call)).is_err() {
        provide_telemetry::get_logger(Some(LOGGER)).warn("session_watcher_panicked");
    }
}

impl Shared {
    fn take_output(&self, data: &[u8], text: &str) {
        lock(&self.captures).append(text);
        self.tell(WatchEvent::Output { data, text });
        if data.is_empty() {
            lock(&self.screen).emulator.finish();
        } else {
            lock(&self.screen).emulator.process(data);
        }
        self.changed();
    }

    /// Counts a screen change and wakes whoever waits for one.
    pub(super) fn changed(&self) {
        self.changes.send_modify(|seq| *seq = seq.saturating_add(1));
    }

    /// Tells every watcher, with no lock held: one may add another.
    pub(super) fn tell(&self, event: WatchEvent<'_>) {
        let watchers = lock(&self.watchers).clone();
        for watcher in watchers {
            guarded(|| watcher(event));
        }
    }
}

/// Takes the control frames out of one connection's output.
struct FrameSplitter {
    encoding: Encoding,
    /// A read can end inside a character, even inside a control frame.
    utf8: Utf8Decoder,
    decoder: Decoder,
}

impl FrameSplitter {
    fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            utf8: Utf8Decoder::default(),
            decoder: Decoder::new(DecoderOptions::default()),
        }
    }

    /// Hands the frames in `data` to their watchers and returns the output
    /// that is left, encoded as it came.
    fn split(&mut self, shared: &Shared, data: &[u8]) -> Vec<u8> {
        let text = match self.encoding {
            Encoding::Cp437 => decode_cp437(data),
            Encoding::Utf8 => self.utf8.decode(data),
        };
        let Ok(chunks) = self.decoder.feed(&text) else {
            // No use to anyone, like any other unreadable read: the reader
            // goes on with the next one.
            provide_telemetry::get_logger(Some(LOGGER)).warn("session_control_frame_malformed");
            return Vec::new();
        };
        let watchers = lock(&shared.control_watchers).clone();
        let mut output = String::new();
        for chunk in chunks {
            match chunk {
                Chunk::Data(data) => output.push_str(&data),
                Chunk::Control(payload) | Chunk::Garbled(payload) => {
                    for watcher in &watchers {
                        guarded(|| watcher(&payload));
                    }
                }
            }
        }
        match self.encoding {
            Encoding::Cp437 => encode_cp437(&output),
            Encoding::Utf8 => output.into_bytes(),
        }
    }
}
