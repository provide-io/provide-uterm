// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which snapshot each lease was given last, so that a poll waits for a newer
//! one than that.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::hub::TermHub;

/// Entries kept before those of vanished workers are dropped.
const PRUNE_AT: usize = 1024;

struct Mark {
    hijack_id: String,
    event_seq: u64,
}

/// Per worker, the lease last served and the event it was served.
#[derive(Default)]
pub(super) struct Served(Mutex<HashMap<String, Mark>>);

impl Served {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Mark>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The newest event `hijack_id` was given; 0 for none, as in the reference.
    pub(super) fn last(&self, worker_id: &str, hijack_id: &str) -> u64 {
        let marks = self.lock();
        let mark = marks.get(worker_id).filter(|m| m.hijack_id == hijack_id);
        mark.map_or(0, |mark| mark.event_seq)
    }

    /// Notes that `hijack_id`, which holds the worker, was given `event_seq`.
    pub(super) fn note(&self, hub: &TermHub, worker_id: &str, hijack_id: &str, event_seq: u64) {
        let mut marks = self.lock();
        if marks.len() >= PRUNE_AT && !marks.contains_key(worker_id) {
            marks.retain(|worker_id, _| hub.registry().contains(worker_id));
        }
        let mark = Mark {
            hijack_id: hijack_id.to_owned(),
            event_seq,
        };
        marks.insert(worker_id.to_owned(), mark);
    }
}
