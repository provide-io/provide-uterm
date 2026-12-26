// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Refusing share-viewer tokens already handed out.
//!
//! A share viewer's token cannot be called back, so the time of a revocation
//! is kept instead, and tokens issued up to it are refused. There is one
//! cutoff per session, for all of its viewers, and one per share subject.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::{MutexGuard, PoisonError};

use serde_json::Value;

use super::authorization::{is_share_grant, AuthorizationService};
use super::principal::Principal;
use super::roles::Role;

/// The sessions that can hold a cutoff at once. A revocation past that is
/// refused: dropping another session's cutoff would readmit its viewers.
pub const SHARE_VIEWER_REVOCATIONS_MAX: usize = 10_000;

/// The session cutoffs one principal can hold. Past that its own oldest makes
/// room, so that no owner can fill the table for the others.
pub const SHARE_VIEWER_REVOCATIONS_PER_PRINCIPAL_MAX: usize = 100;

/// How long a cutoff is kept, in seconds. A share token must live for less.
pub const SHARE_VIEWER_REVOCATION_TTL_S: f64 = 86_400.0;

/// The subject cutoffs one session can hold.
pub const SHARE_VIEWER_SUBJECT_REVOCATIONS_PER_SESSION_MAX: usize = 100;

/// The subject cutoffs held at once, over all sessions.
pub const SHARE_VIEWER_SUBJECT_REVOCATIONS_MAX: usize = 10_000;

/// The longest share subject that can be revoked, in bytes.
pub const SHARE_VIEWER_SUBJECT_MAX_BYTES: usize = 512;

/// The largest revocation request read, in bytes.
pub const SHARE_VIEWER_REVOKE_BODY_MAX_BYTES: usize = 4096;

/// Why a revocation was not recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ShareViewerRevocationError {
    /// The table is full of cutoffs that still protect something.
    #[error("share-viewer revocation table is full")]
    Full,
    /// The session has its cap of subject cutoffs.
    #[error("share-viewer subject revocation table is full for this session")]
    SessionFull,
}

/// What a session-wide revocation did.
#[derive(Debug, Clone, PartialEq)]
pub struct Revoked {
    /// The cutoff: tokens issued at or before it are refused.
    pub cutoff: f64,
    /// The session whose cutoff was dropped to keep the revoker within its
    /// cap. The caller audits it.
    pub evicted: Option<String>,
}

/// Whether `principal` is a link to watch `session_id` and nothing more.
///
/// An owner, an operator or an admin is not one. Nor is whoever holds a tunnel
/// link, which is revoked by changing its token.
#[must_use]
pub fn is_share_viewer(principal: &Principal, session_id: &str) -> bool {
    is_share_grant(&principal.subject_id, session_id)
        && !principal.tunnel_share
        && principal.link.is_none()
        && principal.roles.iter().all(|role| *role == Role::Viewer)
        && principal.admin_session_scope.is_none()
}

/// Whether a share viewer of `session_id` could have this subject.
#[must_use]
pub fn is_share_subject_of(subject: &str, session_id: &str) -> bool {
    // `share:`, the id, `:` and at least one byte more.
    is_share_grant(subject, session_id)
        && subject.len() > "share:".len() + session_id.len() + 1
        && subject.len() <= SHARE_VIEWER_SUBJECT_MAX_BYTES
}

/// When the token behind `principal` was issued, if it says so in a number.
fn issued_at(principal: &Principal) -> Option<f64> {
    match principal.claims.get("iat")? {
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
}

/// Keys and their cutoffs, in the order they were last set.
#[derive(Debug)]
struct Cutoffs<K> {
    held: HashMap<K, (u64, f64)>,
    order: BTreeMap<u64, K>,
    next: u64,
}

impl<K> Default for Cutoffs<K> {
    fn default() -> Self {
        Self {
            held: HashMap::new(),
            order: BTreeMap::new(),
            next: 0,
        }
    }
}

impl<K: Clone + Eq + Hash> Cutoffs<K> {
    fn get(&self, key: &K) -> Option<f64> {
        self.held.get(key).map(|(_, cutoff)| *cutoff)
    }

    fn set(&mut self, key: K, cutoff: f64) {
        self.remove(&key);
        self.order.insert(self.next, key.clone());
        self.held.insert(key, (self.next, cutoff));
        self.next += 1;
    }

    fn remove(&mut self, key: &K) {
        if let Some((at, _)) = self.held.remove(key) {
            self.order.remove(&at);
        }
    }

    /// The oldest key, if its cutoff is before `horizon`.
    fn stale(&self, horizon: f64) -> Option<K> {
        let oldest = self.order.values().next()?;
        self.get(oldest)
            .is_some_and(|cutoff| cutoff < horizon)
            .then(|| oldest.clone())
    }
}

/// The cutoffs an [`AuthorizationService`] holds.
#[derive(Debug, Default)]
pub(super) struct Revocations {
    sessions: Cutoffs<String>,
    /// The capped principal a session's cutoff counts against.
    revokers: HashMap<String, String>,
    /// That principal's sessions, oldest first.
    revoked_by: HashMap<String, Vec<String>>,
    subjects: Cutoffs<(String, String)>,
    subjects_of: HashMap<String, Vec<String>>,
}

impl Revocations {
    fn drop_session(&mut self, session_id: &str) {
        self.sessions.remove(&session_id.to_owned());
        if let Some(revoker) = self.revokers.remove(session_id) {
            remove_from(&mut self.revoked_by, &revoker, session_id);
        }
    }

    fn drop_subject(&mut self, session_id: &str, subject: &str) {
        self.subjects
            .remove(&(session_id.to_owned(), subject.to_owned()));
        remove_from(&mut self.subjects_of, session_id, subject);
    }

    fn revoke(
        &mut self,
        session_id: &str,
        now: f64,
        revoker: Option<&str>,
    ) -> Result<Revoked, ShareViewerRevocationError> {
        while let Some(stale) = self.sessions.stale(now - SHARE_VIEWER_REVOCATION_TTL_S) {
            self.drop_session(&stale);
        }
        let mut evicted = None;
        // A cutoff stays with who first made it, so that nobody can move
        // another's into their own quota and then push it out.
        let owner = if self.sessions.get(&session_id.to_owned()).is_some() {
            self.revokers.get(session_id).cloned()
        } else {
            let mine = revoker.and_then(|revoker| self.revoked_by.get(revoker));
            let over = mine.filter(|m| m.len() >= SHARE_VIEWER_REVOCATIONS_PER_PRINCIPAL_MAX);
            evicted = over.and_then(|mine| mine.first().cloned());
            if evicted.is_none() && self.sessions.held.len() >= SHARE_VIEWER_REVOCATIONS_MAX {
                return Err(ShareViewerRevocationError::Full);
            }
            revoker.map(str::to_owned)
        };
        if let Some(evicted) = &evicted {
            self.drop_session(evicted);
        }
        self.drop_session(session_id);
        self.sessions.set(session_id.to_owned(), now);
        if let Some(owner) = owner {
            let mine = self.revoked_by.entry(owner.clone()).or_default();
            mine.push(session_id.to_owned());
            self.revokers.insert(session_id.to_owned(), owner);
        }
        // Subject cutoffs up to this one refuse nothing it does not.
        for subject in self
            .subjects_of
            .get(session_id)
            .cloned()
            .unwrap_or_default()
        {
            let key = (session_id.to_owned(), subject);
            if self.subjects.get(&key).is_some_and(|cutoff| cutoff <= now) {
                self.drop_subject(session_id, &key.1);
            }
        }
        Ok(Revoked {
            cutoff: now,
            evicted,
        })
    }

    fn revoke_subject(
        &mut self,
        session_id: &str,
        subject: &str,
        now: f64,
    ) -> Result<f64, ShareViewerRevocationError> {
        while let Some((session, stale)) = self.subjects.stale(now - SHARE_VIEWER_REVOCATION_TTL_S)
        {
            self.drop_subject(&session, &stale);
        }
        let key = (session_id.to_owned(), subject.to_owned());
        if self.subjects.get(&key).is_none() {
            let held = self.subjects_of.get(session_id).map_or(0, Vec::len);
            if held >= SHARE_VIEWER_SUBJECT_REVOCATIONS_PER_SESSION_MAX {
                return Err(ShareViewerRevocationError::SessionFull);
            }
            if self.subjects.held.len() >= SHARE_VIEWER_SUBJECT_REVOCATIONS_MAX {
                return Err(ShareViewerRevocationError::Full);
            }
            let held = self.subjects_of.entry(session_id.to_owned()).or_default();
            held.push(subject.to_owned());
        }
        self.subjects.set(key, now);
        Ok(now)
    }
}

/// Takes `item` out of the list under `key`, and the list if that empties it.
fn remove_from(lists: &mut HashMap<String, Vec<String>>, key: &str, item: &str) {
    if let Some(list) = lists.get_mut(key) {
        list.retain(|one| one != item);
        if list.is_empty() {
            lists.remove(key);
        }
    }
}

impl AuthorizationService {
    fn revocations(&self) -> MutexGuard<'_, Revocations> {
        self.revocations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Refuses every share-viewer token for `session_id` issued up to `now`,
    /// in Unix seconds, the clock of a token's `iat`. A token of the same
    /// second is refused too, as `iat` cannot say which came first.
    ///
    /// A new cutoff counts against `revoker`, whose own oldest is dropped
    /// past [`SHARE_VIEWER_REVOCATIONS_PER_PRINCIPAL_MAX`]. `None` is for a
    /// global admin, who has no cap.
    ///
    /// # Errors
    ///
    /// The table is full and this session has no cutoff yet. Nothing changed.
    pub fn revoke_share_viewers(
        &self,
        session_id: &str,
        now: f64,
        revoker: Option<&str>,
    ) -> Result<Revoked, ShareViewerRevocationError> {
        self.revocations().revoke(session_id, now, revoker)
    }

    /// Refuses the tokens of one share subject issued up to `now`. The
    /// session's other viewers stay, and so does a token made for the subject
    /// later. The caller checks [`is_share_subject_of`].
    ///
    /// # Errors
    ///
    /// The subject is new, and the session or the whole table is full.
    pub fn revoke_share_viewer_subject(
        &self,
        session_id: &str,
        subject: &str,
        now: f64,
    ) -> Result<f64, ShareViewerRevocationError> {
        self.revocations().revoke_subject(session_id, subject, now)
    }

    /// The sessions with a cutoff of either kind: those with one for all
    /// viewers in the order set, then the others by name.
    #[must_use]
    pub fn share_viewer_revoked_sessions(&self) -> Vec<String> {
        let held = self.revocations();
        let mut sessions: Vec<String> = held.sessions.order.values().cloned().collect();
        let mut others: Vec<String> = held.subjects_of.keys().cloned().collect();
        others.retain(|session| held.sessions.get(session).is_none());
        others.sort_unstable();
        sessions.append(&mut others);
        sessions
    }

    /// Drops the cutoffs of a deleted session.
    pub fn forget_share_viewers(&self, session_id: &str) {
        let mut held = self.revocations();
        held.drop_session(session_id);
        for subject in held
            .subjects_of
            .get(session_id)
            .cloned()
            .unwrap_or_default()
        {
            held.drop_subject(session_id, &subject);
        }
    }

    /// The cutoff for all viewers of `session_id`.
    #[must_use]
    pub fn share_viewer_revocation(&self, session_id: &str) -> Option<f64> {
        self.revocations().sessions.get(&session_id.to_owned())
    }

    /// The cutoff for one share subject of `session_id`.
    #[must_use]
    pub fn share_viewer_subject_revocation(&self, session_id: &str, subject: &str) -> Option<f64> {
        let key = (session_id.to_owned(), subject.to_owned());
        self.revocations().subjects.get(&key)
    }

    /// Whether `principal` is a share viewer whose token is not after the
    /// later of the two cutoffs. A token that does not say when it was issued
    /// is taken to be from before.
    #[must_use]
    pub fn share_viewer_revoked(&self, principal: &Principal, session_id: &str) -> bool {
        if !is_share_viewer(principal, session_id) {
            return false;
        }
        let key = (session_id.to_owned(), principal.subject_id.clone());
        let held = self.revocations();
        let cutoffs = [held.sessions.get(&key.0), held.subjects.get(&key)];
        let cutoff = cutoffs.into_iter().flatten().reduce(f64::max);
        cutoff
            .is_some_and(|cutoff| issued_at(principal).is_none_or(|at| at.is_nan() || at <= cutoff))
    }
}
