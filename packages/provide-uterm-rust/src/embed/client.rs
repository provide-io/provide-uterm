// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A client's end of a session: a bounded queue of units.

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use super::{lock, BackpressurePolicy, ClientMetadata, EmbedError};

/// The queue between a session and one client.
#[derive(Debug)]
pub(super) struct ClientQueue {
    pub(super) metadata: ClientMetadata,
    state: Mutex<QueueState>,
    changed: Notify,
}

#[derive(Debug, Default)]
struct QueueState {
    units: VecDeque<Arc<[u8]>>,
    closed: bool,
}

impl ClientQueue {
    pub(super) fn new(metadata: ClientMetadata) -> Self {
        Self {
            metadata,
            state: Mutex::default(),
            changed: Notify::new(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        !lock(&self.state).closed
    }

    /// Queues a unit, or does what the client's policy says when the queue is
    /// full. Whether the client is still attached.
    pub(super) fn push(&self, unit: &Arc<[u8]>) -> bool {
        let mut state = lock(&self.state);
        if state.closed {
            return false;
        }
        if state.units.len() >= self.metadata.queue_capacity.max(1) {
            match self.metadata.backpressure {
                BackpressurePolicy::DropOldest => drop(state.units.pop_front()),
                BackpressurePolicy::DropNewest => return true,
                BackpressurePolicy::Disconnect => state.closed = true,
            }
        }
        let open = !state.closed;
        if open {
            state.units.push_back(Arc::clone(unit));
        }
        drop(state);
        self.changed.notify_waiters();
        open
    }

    pub(super) fn close(&self) {
        lock(&self.state).closed = true;
        self.changed.notify_waiters();
    }

    /// The next unit, the end, or nothing yet.
    fn poll(&self) -> Option<Result<Vec<u8>, EmbedError>> {
        let mut state = lock(&self.state);
        match state.units.pop_front() {
            Some(unit) => Some(Ok(unit.to_vec())),
            None if state.closed => Some(Err(EmbedError::ClientClosed)),
            None => None,
        }
    }
}

/// A client attached to a session. Dropping it detaches the client.
#[derive(Debug)]
pub struct ClientHandle {
    pub(super) queue: Arc<ClientQueue>,
}

impl ClientHandle {
    /// The client's id.
    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.queue.metadata.client_id
    }

    /// What the client was attached with.
    #[must_use]
    pub fn metadata(&self) -> &ClientMetadata {
        &self.queue.metadata
    }

    /// Whether the session still delivers to this client.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        self.queue.is_open()
    }

    /// Waits for the next unit. What was queued before the client was detached
    /// is still delivered. Dropping the future loses nothing.
    ///
    /// # Errors
    /// [`EmbedError::ClientClosed`] once the client is detached and its queue
    /// is empty.
    pub async fn receive(&self) -> Result<Vec<u8>, EmbedError> {
        loop {
            let mut changed = pin!(self.queue.changed.notified());
            // Before looking, so that no unit slips in between.
            changed.as_mut().enable();
            if let Some(unit) = self.queue.poll() {
                return unit;
            }
            changed.await;
        }
    }
}

impl Drop for ClientHandle {
    fn drop(&mut self) {
        self.queue.close();
    }
}
