// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tables, and the optimistic-concurrency rules over them.

use std::collections::BTreeMap;

use crate::controlplane::{
    ApprovalRecord, GraphicalTargetRecord, LeaseRecord, ResumeTokenRecord, SessionRecord,
    SessionTokenRecord, SshKeyRecord,
};

/// One table.
pub(super) type Table<K, V> = BTreeMap<K, V>;

/// The control-plane tables, keyed as the `SQLite` primary keys.
#[derive(Clone, Default)]
pub(super) struct State {
    /// By `(session_id, token_kind)`.
    pub(super) session_tokens: Table<(String, String), SessionTokenRecord>,
    pub(super) resume_tokens: Table<String, ResumeTokenRecord>,
    pub(super) sessions: Table<String, SessionRecord>,
    pub(super) approvals: Table<String, ApprovalRecord>,
    pub(super) leases: Table<String, LeaseRecord>,
    pub(super) graphical_targets: Table<String, GraphicalTargetRecord>,
    pub(super) ssh_keys: Table<String, SshKeyRecord>,
}

impl State {
    /// How many rows there are that can grow too old.
    fn len(&self) -> usize {
        self.session_tokens.len()
            + self.resume_tokens.len()
            + self.sessions.len()
            + self.approvals.len()
            + self.leases.len()
            + self.graphical_targets.len()
    }

    /// Drops rows strictly older than `cutoff`; an unset time never matches.
    pub(super) fn reap(&mut self, cutoff: f64) -> usize {
        let old = |at: Option<f64>| at.is_some_and(|at| at < cutoff);
        let before = self.len();
        self.resume_tokens
            .retain(|_, row| !(old(row.revoked_at) || row.expires_at < cutoff));
        self.session_tokens
            .retain(|_, row| !(old(row.revoked_at) || old(row.expires_at)));
        self.sessions.retain(|_, row| !old(row.deleted_at));
        self.leases
            .retain(|_, row| !(old(row.deleted_at) || row.lease_expires_at < cutoff));
        self.approvals.retain(|_, row| !old(row.resolved_at));
        before - self.len()
    }

    /// Whether a row changed between `snapshot` and `working` was changed in
    /// `self` too.
    pub(super) fn conflicts(&self, snapshot: &Self, working: &Self) -> bool {
        table_conflicts(
            &self.session_tokens,
            &snapshot.session_tokens,
            &working.session_tokens,
        ) || table_conflicts(
            &self.resume_tokens,
            &snapshot.resume_tokens,
            &working.resume_tokens,
        ) || table_conflicts(&self.sessions, &snapshot.sessions, &working.sessions)
            || table_conflicts(&self.approvals, &snapshot.approvals, &working.approvals)
            || table_conflicts(&self.leases, &snapshot.leases, &working.leases)
            || table_conflicts(
                &self.graphical_targets,
                &snapshot.graphical_targets,
                &working.graphical_targets,
            )
            || table_conflicts(&self.ssh_keys, &snapshot.ssh_keys, &working.ssh_keys)
    }

    /// Applies only the rows changed between `snapshot` and `working`.
    pub(super) fn merge(&mut self, snapshot: &Self, working: &Self) {
        merge_table(
            &mut self.session_tokens,
            &snapshot.session_tokens,
            &working.session_tokens,
        );
        merge_table(
            &mut self.resume_tokens,
            &snapshot.resume_tokens,
            &working.resume_tokens,
        );
        merge_table(&mut self.sessions, &snapshot.sessions, &working.sessions);
        merge_table(&mut self.approvals, &snapshot.approvals, &working.approvals);
        merge_table(&mut self.leases, &snapshot.leases, &working.leases);
        merge_table(
            &mut self.graphical_targets,
            &snapshot.graphical_targets,
            &working.graphical_targets,
        );
        merge_table(&mut self.ssh_keys, &snapshot.ssh_keys, &working.ssh_keys);
    }
}

/// The keys whose value differs between the two tables.
fn changed<'a, K: Ord, V: PartialEq>(
    snapshot: &'a Table<K, V>,
    working: &'a Table<K, V>,
) -> impl Iterator<Item = &'a K> {
    let written = working
        .iter()
        .filter(|(key, row)| snapshot.get(*key) != Some(*row))
        .map(|(key, _)| key);
    let removed = snapshot.keys().filter(|key| !working.contains_key(*key));
    written.chain(removed)
}

fn table_conflicts<K: Ord, V: PartialEq>(
    root: &Table<K, V>,
    snapshot: &Table<K, V>,
    working: &Table<K, V>,
) -> bool {
    changed(snapshot, working).any(|key| root.get(key) != snapshot.get(key))
}

fn merge_table<K: Ord + Clone, V: PartialEq + Clone>(
    root: &mut Table<K, V>,
    snapshot: &Table<K, V>,
    working: &Table<K, V>,
) {
    for key in changed(snapshot, working) {
        match working.get(key) {
            Some(row) => {
                root.insert(key.clone(), row.clone());
            }
            None => {
                root.remove(key);
            }
        }
    }
}
