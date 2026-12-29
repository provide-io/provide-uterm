// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Where groups are kept.

use std::sync::{Mutex, MutexGuard, PoisonError};

use indexmap::IndexMap;

use super::models::FanOutGroup;

/// Most subjects one group is shared with.
pub const MAX_GRANTS: usize = 1000;

/// Keeps fan-out groups. Implementations hand out copies.
pub trait FanOutStore: Send + Sync {
    /// Stores a group, replacing one of the same id.
    fn save(&self, group: FanOutGroup);
    /// The group.
    fn get(&self, group_id: &str) -> Option<FanOutGroup>;
    /// Forgets a group, if there is one.
    fn delete(&self, group_id: &str);
    /// Shares a group with `grantee` if `creator` made it, in one step.
    /// `false` when there is no such group, it is not theirs, or it is shared
    /// with [`MAX_GRANTS`] others.
    fn grant_access(&self, group_id: &str, grantee: &str, creator: &str) -> bool;
    /// The groups a subject made or was granted, oldest first.
    fn list_for_principal(&self, subject: &str) -> Vec<FanOutGroup>;
    /// How many groups there are.
    fn count(&self) -> usize;
}

/// The in-memory [`FanOutStore`]; a restart empties it.
#[derive(Debug, Default)]
pub struct InMemoryFanOutStore {
    groups: Mutex<IndexMap<String, FanOutGroup>>,
}

impl InMemoryFanOutStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn groups(&self) -> MutexGuard<'_, IndexMap<String, FanOutGroup>> {
        // Every critical section is one map operation, so a poisoned lock
        // holds consistent data.
        self.groups.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl FanOutStore for InMemoryFanOutStore {
    fn save(&self, group: FanOutGroup) {
        self.groups().insert(group.group_id.clone(), group);
    }

    fn get(&self, group_id: &str) -> Option<FanOutGroup> {
        self.groups().get(group_id).cloned()
    }

    fn delete(&self, group_id: &str) {
        self.groups().shift_remove(group_id);
    }

    fn grant_access(&self, group_id: &str, grantee: &str, creator: &str) -> bool {
        let mut groups = self.groups();
        let Some(group) = groups
            .get_mut(group_id)
            .filter(|group| group.created_by == creator)
        else {
            return false;
        };
        if group.grants.iter().any(|g| g == grantee) {
            return true;
        }
        if group.grants.len() >= MAX_GRANTS {
            return false;
        }
        group.grants.push(grantee.to_owned());
        true
    }

    fn list_for_principal(&self, subject: &str) -> Vec<FanOutGroup> {
        self.groups()
            .values()
            .filter(|group| group.is_visible_to(subject))
            .cloned()
            .collect()
    }

    fn count(&self) -> usize {
        self.groups().len()
    }
}
