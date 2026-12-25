// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Presence messages on their way to the hub.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use crate::deckmux::{Broadcaster, DeckMuxError, Message};
use crate::hub::TermHub;

/// Most presence messages waiting per worker.
const MAX_QUEUED: usize = 256;

type Queues = Mutex<HashMap<String, VecDeque<Message>>>;

/// Hands presence messages to the hub in order. Presence is reported from
/// synchronous code and the hub's broadcast waits for sockets, so each worker
/// with messages has one task sending them; a worker with none has no entry.
pub(super) struct PresenceBroadcaster {
    hub: TermHub,
    queues: Arc<Queues>,
}

impl PresenceBroadcaster {
    pub(super) fn new(hub: TermHub) -> Self {
        Self {
            hub,
            queues: Arc::default(),
        }
    }
}

/// The next message for a worker, forgetting its queue once it is empty.
fn next(queues: &Queues, worker_id: &str) -> Option<Message> {
    let mut queues = queues.lock().unwrap_or_else(PoisonError::into_inner);
    let message = queues.get_mut(worker_id).and_then(VecDeque::pop_front);
    if message.is_none() {
        queues.remove(worker_id);
    }
    message
}

impl Broadcaster for PresenceBroadcaster {
    fn broadcast(&self, worker_id: &str, msg: &Message) -> Result<(), DeckMuxError> {
        {
            let mut queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(queue) = queues.get_mut(worker_id) {
                if queue.len() >= MAX_QUEUED {
                    return Err(DeckMuxError::Broadcast("presence queue is full".to_owned()));
                }
                queue.push_back(msg.clone());
                return Ok(());
            }
            queues.insert(worker_id.to_owned(), VecDeque::from([msg.clone()]));
        }
        let (hub, queues) = (self.hub.clone(), Arc::clone(&self.queues));
        let worker_id = worker_id.to_owned();
        self.hub.spawn_background(async move {
            while let Some(message) = next(&queues, &worker_id) {
                if let Err(error) = hub.broadcast(&worker_id, &message).await {
                    super::log_warn(&format!("presence_broadcast_failed error={error}"));
                }
            }
        });
        Ok(())
    }
}
