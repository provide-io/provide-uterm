// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The ids of the passes that were used, each until its pass has expired.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

use super::PassRefusal;

/// How many used passes are remembered at once.
pub const MAX_USED_PASSES: usize = 100_000;

/// A table that never drops a pass that is still good: when it is full, there
/// is no room for another.
#[derive(Debug)]
pub struct UsedPasses {
    limit: usize,
    ids: HashSet<String>,
    expiry: BinaryHeap<Reverse<(u64, String)>>,
}

impl UsedPasses {
    /// An empty table with room for `limit`.
    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            ids: HashSet::new(),
            expiry: BinaryHeap::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.ids.len()
    }

    /// Takes note of `pass_id`, unless it was used or there is no room.
    // A time that every port reads exactly.
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn take(&mut self, pass_id: &str, until: u64, now: f64) -> Result<(), PassRefusal> {
        while let Some(Reverse((over, _))) = self.expiry.peek() {
            if *over as f64 > now {
                break;
            }
            if let Some(Reverse((_, id))) = self.expiry.pop() {
                self.ids.remove(&id);
            }
        }
        if self.ids.contains(pass_id) {
            return Err(PassRefusal::Used);
        }
        if self.ids.len() >= self.limit {
            return Err(PassRefusal::Full);
        }
        self.ids.insert(pass_id.to_owned());
        self.expiry.push(Reverse((until, pass_id.to_owned())));
        Ok(())
    }
}
