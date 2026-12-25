// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A capture socket's output, as a transport.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::time::{sleep, Instant};

use super::base::lock;
use crate::pty::CaptureConnector;
use crate::transports::{
    CloseInitiator, ConnectOptions, ConnectionTransport, TransportClose, TransportClosedError,
    TransportError, TransportFuture,
};

/// How often the capture queue is looked at while waiting for output.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Bounds the output kept to redraw the screen from. Past it a redraw begins
/// in the middle of a paint and settles at the next clear.
pub const MAX_REDRAW_BYTES: usize = 512 * 1024;

/// Erase display, switch to the alternate screen, full reset. A full-screen
/// program begins each whole paint with one, so the output after the last of
/// them is what draws the current screen from nothing.
const FULL_CLEARS: [&[u8]; 3] = [b"\x1b[2J", b"\x1b[?1049h", b"\x1bc"];
const LONGEST_CLEAR: usize = 8;

/// Told of a new size, and given the output to redraw the screen from.
pub type ResizeHook = Box<dyn Fn(u16, u16, &[u8]) + Send + Sync>;

/// The output since the last full clear, up to [`MAX_REDRAW_BYTES`].
#[derive(Default)]
pub(super) struct Redraw(Vec<u8>);

impl Redraw {
    pub(super) fn note(&mut self, data: &[u8]) {
        // A clear can lie across what was noted before and this.
        let from = self.0.len().saturating_sub(LONGEST_CLEAR - 1);
        self.0.extend_from_slice(data);
        let last = (from..self.0.len()).rev().find(|&at| {
            self.0
                .get(at..)
                .is_some_and(|rest| FULL_CLEARS.iter().any(|clear| rest.starts_with(clear)))
        });
        let over = self.0.len().saturating_sub(MAX_REDRAW_BYTES);
        self.0.drain(..last.unwrap_or(0).max(over));
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Default)]
struct State {
    /// Output taken from the capture side and not yet received.
    pending: Vec<u8>,
    redraw: Redraw,
    /// The terminal has a new size, to be told once all output that came
    /// before it has been received: the redraw contains that output already.
    resized: bool,
}

/// Turns a [`CaptureConnector`] into a [`ConnectionTransport`]: connecting
/// binds its socket, what it captured is received, and what is sent goes to
/// the captured shell's keystroke socket if it has one.
pub struct CaptureTransport {
    capture: Arc<CaptureConnector>,
    state: Mutex<State>,
    on_resize: Mutex<Option<Arc<ResizeHook>>>,
}

/// Without the output.
impl fmt::Debug for CaptureTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureTransport").finish_non_exhaustive()
    }
}

impl CaptureTransport {
    /// Wraps `capture`. Nothing is bound until it is connected.
    #[must_use]
    pub fn new(capture: Arc<CaptureConnector>) -> Self {
        Self {
            capture,
            state: Mutex::default(),
            on_resize: Mutex::new(None),
        }
    }

    /// Sets what is called when the terminal's size changes: from within
    /// `receive`, once all output before the change has been received.
    pub fn on_resize(&self, hook: ResizeHook) {
        *lock(&self.on_resize) = Some(Arc::new(hook));
    }

    /// Has a redraw begin with `painted`, a screen drawn by other means.
    pub(super) fn seed_redraw(&self, painted: &[u8]) {
        lock(&self.state).redraw.note(painted);
    }

    /// Up to `max_bytes` of output, if there is any.
    fn take(&self, max_bytes: usize) -> Vec<u8> {
        let mut state = lock(&self.state);
        // Left in its own, bounded queue while there is output here, so that
        // a slow reader cannot make this side grow.
        if state.pending.is_empty() {
            self.poll(&mut state);
        }
        let size = state.pending.len().min(max_bytes);
        state.pending.drain(..size).collect()
    }

    fn poll(&self, state: &mut State) {
        if std::mem::take(&mut state.resized) {
            let size = self.capture.size();
            let hook = lock(&self.on_resize).clone();
            if let Some(hook) = hook {
                hook(size.cols(), size.rows(), state.redraw.bytes());
            }
        }
        for frame in self.capture.poll_messages() {
            match frame.get("type").and_then(Value::as_str) {
                Some("snapshot") => state.resized = true,
                Some("term") => {
                    let data = frame.get("data").and_then(Value::as_str);
                    let data = data.unwrap_or_default().as_bytes();
                    state.pending.extend_from_slice(data);
                    state.redraw.note(data);
                }
                _ => {}
            }
        }
    }
}

impl ConnectionTransport for CaptureTransport {
    /// Binds the capture socket, whose path the capture side knows.
    fn connect<'a>(&'a self, _: &'a str, _: u16, _: &'a ConnectOptions) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            // It may be bound still, for a connection given up half-way.
            self.disconnect().await?;
            let started = self.capture.start().await;
            started.map_err(|error| TransportError::Connect {
                target: format!("unix:{}", self.capture.capture_socket().path()),
                source: error.into(),
            })
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            let stopped = self.capture.stop().await;
            stopped.map_err(|error| TransportError::Other(error.to_string()))
        })
    }

    /// Without a keystroke socket the session is only observed, and what is
    /// sent is dropped.
    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            self.capture
                .handle_input(&String::from_utf8_lossy(data))
                .await;
            Ok(())
        })
    }

    fn receive(&self, max_bytes: usize, within: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            if max_bytes == 0 {
                return Err(TransportError::InvalidParameter {
                    name: "max_bytes",
                    reason: "must be at least 1".to_owned(),
                });
            }
            let started = Instant::now();
            loop {
                let data = self.take(max_bytes);
                if !data.is_empty() {
                    return Ok(data);
                }
                if !self.capture.is_connected() {
                    let close = TransportClose::new(CloseInitiator::Local)
                        .with_detail("capture socket closed");
                    return Err(TransportClosedError::new("connection closed", close).into());
                }
                let left = within.saturating_sub(started.elapsed());
                if left.is_zero() {
                    return Ok(Vec::new());
                }
                sleep(left.min(POLL_INTERVAL)).await;
            }
        })
    }

    fn is_connected(&self) -> bool {
        self.capture.is_connected()
    }
}
