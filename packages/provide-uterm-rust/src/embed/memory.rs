// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An upstream without a network, driven by the host.

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::Mutex;

use async_trait::async_trait;
use tokio::sync::Notify;

use super::{lock, BoxError, EmbedError, UpstreamPipe};

/// Units waiting to be received.
const MAX_INBOUND: usize = 1024;

/// What both in-memory pipes are made of: what is still to be received, and
/// what was sent.
#[derive(Debug, Default)]
pub(super) struct Wire {
    state: Mutex<WireState>,
    changed: Notify,
}

#[derive(Debug, Default)]
struct WireState {
    inbound: VecDeque<Vec<u8>>,
    sent: Vec<Vec<u8>>,
    connected: bool,
    closed: bool,
}

impl Wire {
    pub(super) fn is_connected(&self) -> bool {
        let state = lock(&self.state);
        state.connected && !state.closed
    }

    pub(super) fn connect(&self) -> Result<(), EmbedError> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(EmbedError::NotConnected);
        }
        state.connected = true;
        Ok(())
    }

    pub(super) fn close(&self) {
        lock(&self.state).closed = true;
        self.changed.notify_waiters();
    }

    pub(super) fn send(&self, data: Vec<u8>) -> Result<(), EmbedError> {
        let mut state = lock(&self.state);
        if state.closed || !state.connected {
            return Err(EmbedError::NotConnected);
        }
        state.sent.push(data);
        Ok(())
    }

    pub(super) fn sent(&self) -> Vec<Vec<u8>> {
        lock(&self.state).sent.clone()
    }

    pub(super) fn push(&self, data: &[u8]) -> Result<(), EmbedError> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(EmbedError::NotConnected);
        }
        if state.inbound.len() >= MAX_INBOUND {
            return Err(EmbedError::LimitReached {
                what: "inbound units",
                limit: MAX_INBOUND,
            });
        }
        if !data.is_empty() {
            state.inbound.push_back(data.to_vec());
        }
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }

    /// The next unit, or none once the wire is closed and empty.
    pub(super) async fn receive(&self) -> Option<Vec<u8>> {
        loop {
            let mut changed = pin!(self.changed.notified());
            // Before looking, so that no unit slips in between.
            changed.as_mut().enable();
            {
                let mut state = lock(&self.state);
                let unit = state.inbound.pop_front();
                if unit.is_some() || state.closed {
                    return unit;
                }
            }
            changed.await;
        }
    }
}

/// An upstream for tests and demonstrations: the host plays the remote end and
/// can look at everything sent to it. It opens once.
#[derive(Debug, Default)]
pub struct MemoryUpstream {
    wire: Wire,
}

impl MemoryUpstream {
    /// A pipe that is not connected yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything sent so far.
    #[must_use]
    pub fn sent(&self) -> Vec<Vec<u8>> {
        self.wire.sent()
    }

    /// Has the remote end send something.
    ///
    /// # Errors
    /// [`EmbedError::NotConnected`] once it is closed, or
    /// [`EmbedError::LimitReached`] when nobody receives.
    pub fn push_from_remote(&self, data: &[u8]) -> Result<(), EmbedError> {
        self.wire.push(data)
    }

    /// Has the remote end hang up. What it sent before can still be received.
    pub fn complete_remote(&self) {
        self.wire.close();
    }
}

#[async_trait]
impl UpstreamPipe for MemoryUpstream {
    fn is_connected(&self) -> bool {
        self.wire.is_connected()
    }

    async fn connect(&self) -> Result<(), BoxError> {
        Ok(self.wire.connect()?)
    }

    async fn disconnect(&self) -> Result<(), BoxError> {
        self.wire.close();
        Ok(())
    }

    async fn send(&self, data: &[u8]) -> Result<(), BoxError> {
        Ok(self.wire.send(data.to_vec())?)
    }

    async fn receive(&self) -> Result<Vec<u8>, BoxError> {
        Ok(self.wire.receive().await.unwrap_or_default())
    }
}
