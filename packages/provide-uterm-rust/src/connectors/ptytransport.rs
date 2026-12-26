// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A program of this machine in a terminal, as a transport.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::pty::PtyConnector;
use crate::transports::{
    CloseInitiator, ConnectOptions, ConnectionTransport, TransportClose, TransportClosedError,
    TransportError, TransportFuture,
};

/// What the program has printed and nobody has received yet.
struct Output {
    reads: mpsc::Receiver<Vec<u8>>,
    /// The rest of a read that was larger than what was asked for.
    pending: Vec<u8>,
}

/// Turns a [`PtyConnector`] into a [`ConnectionTransport`]: connecting starts
/// its program, what that prints is received, and what is sent is typed.
///
/// The program ends when the transport disconnects, and when both it and the
/// connector are dropped.
pub struct PtyTransport {
    program: Arc<PtyConnector>,
    output: tokio::sync::Mutex<Option<Output>>,
    is_connected: AtomicBool,
}

impl fmt::Debug for PtyTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PtyTransport")
            .field("program", &self.program)
            .finish_non_exhaustive()
    }
}

impl PtyTransport {
    /// Wraps `program`. Nothing is started until it is connected.
    #[must_use]
    pub fn new(program: Arc<PtyConnector>) -> Self {
        Self {
            program,
            output: tokio::sync::Mutex::default(),
            is_connected: AtomicBool::new(false),
        }
    }
}

impl ConnectionTransport for PtyTransport {
    /// Starts the program. There is no host to connect to, and the size is the
    /// configuration's.
    fn connect<'a>(&'a self, _: &'a str, _: u16, _: &'a ConnectOptions) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            // It may be running still, for a connection given up half-way.
            self.disconnect().await?;
            let reads = self.program.tap();
            let started = self.program.start().await;
            started.map_err(|error| TransportError::Connect {
                target: self.program.command().to_owned(),
                source: error.into(),
            })?;
            *self.output.lock().await = Some(Output {
                reads,
                pending: Vec::new(),
            });
            self.is_connected.store(true, Ordering::SeqCst);
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            self.is_connected.store(false, Ordering::SeqCst);
            // This ends the output as well, and so wakes whoever waits for it.
            self.program.stop().await;
            Ok(())
        })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            if !self.is_connected() {
                return Err(TransportError::NotConnected);
            }
            self.program.type_in(data);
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
            let mut output = self.output.lock().await;
            let output = output.as_mut().ok_or(TransportError::NotConnected)?;
            if output.pending.is_empty() {
                match timeout(within, output.reads.recv()).await {
                    Err(_) => return Ok(Vec::new()),
                    Ok(Some(read)) => output.pending = read,
                    Ok(None) => {
                        let close = if self.is_connected.swap(false, Ordering::SeqCst) {
                            TransportClose::new(CloseInitiator::Remote).with_reason("child exited")
                        } else {
                            TransportClose::new(CloseInitiator::Local).with_reason("disconnected")
                        };
                        return Err(TransportClosedError::new("connection closed", close).into());
                    }
                }
            }
            let size = output.pending.len().min(max_bytes);
            Ok(output.pending.drain(..size).collect())
        })
    }

    fn is_connected(&self) -> bool {
        self.is_connected.load(Ordering::SeqCst)
    }
}
