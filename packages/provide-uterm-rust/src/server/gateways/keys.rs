// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whom a registered SSH key stands for, and for how long (Python
//! `server/ssh_keys.py`).
//!
//! The rules are those of `docs/decisions/ard-ssh-gateway-login.md`: a person's own key
//! follows their role and is good while they keep signing in; one that an admin
//! gave them is good until it expires, and never does more than the admin said.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::controlplane::{ControlPlaneError, Engine, SshKeyRecord, SshKeyStore};
use crate::hub::SharedClock;
use crate::serverauth::ssh_key_text::PublicKeyLine;
use crate::serverauth::{Principal, Role, ANONYMOUS};

/// The most keys one person has.
const MAX_KEYS_PER_SUBJECT: usize = 20;
/// The most keys a server has.
const MAX_KEYS: u64 = 100_000;
/// The shortest life of a key that an admin gives somebody, in seconds.
pub(super) const MIN_KEY_LIFETIME_S: u32 = 60;
/// The longest one.
pub(super) const MAX_KEY_LIFETIME_S: u32 = 365 * DAY_S;

const DAY_S: u32 = 86_400;
/// A sign-in is written down at most this often while the role stays the same,
/// in seconds.
const SEEN_EVERY_S: f64 = 60.0;
/// For so many people at once is it remembered that it was.
const SEEN_MAX: usize = 10_000;

/// Why a key opens nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) enum KeyRefusal {
    /// Nobody registered it.
    Unknown,
    /// Its time is over.
    Expired,
    /// Its owner has not signed in for too long.
    Idle,
}

impl KeyRefusal {
    /// The word of the corpus.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown_key",
            Self::Expired => "expired_key",
            Self::Idle => "idle_key",
        }
    }
}

/// Why a key was not registered.
#[derive(Debug, thiserror::Error)]
pub(super) enum AddError {
    /// It is registered already. Whose it is, is not said.
    #[error("this key is registered already")]
    Taken,
    /// Its owner has too many.
    #[error("at most {MAX_KEYS_PER_SUBJECT} keys for one person")]
    TooManyForOne,
    /// The server has too many.
    #[error("this server has no room for another key")]
    TooMany,
    /// The control plane failed.
    #[error(transparent)]
    Store(#[from] ControlPlaneError),
}

/// Whom an admin gives a key to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Given {
    pub(super) subject_id: String,
    pub(super) role: Role,
    pub(super) expires_in_s: u32,
}

/// The one role that says most about what a principal may do.
fn highest_role(principal: &Principal) -> Role {
    let highest = principal.roles.iter().max();
    highest.copied().unwrap_or(Role::Viewer)
}

/// The role of a record. What is no role is the least one.
pub(super) fn role_of(record: &SshKeyRecord) -> Role {
    Role::parse(&record.role).unwrap_or(Role::Viewer)
}

/// Whether a person stands behind `principal`, with all that they may do.
///
/// Not a link, an API key, an admin of one session alone, nor a token that was
/// narrowed: what any of them was given must not outlive it as a key.
pub(super) fn is_ordinary_sign_in(principal: &Principal) -> bool {
    let subject = principal.subject_id.as_str();
    !matches!(subject, "" | ANONYMOUS)
        && !is_no_person(subject)
        && !principal.is_only_a_link()
        && !principal.tunnel_share
        && principal.admin_session_scope.is_none()
        && (principal.scopes.is_empty() || principal.scopes.contains("*"))
}

/// Whether a name is that of a share link or an API key.
pub(super) fn is_no_person(subject: &str) -> bool {
    ["share:", "apikey:"]
        .iter()
        .any(|prefix| subject.starts_with(prefix))
}

/// The tenant and the subject of a person.
type Who = (Option<String>, String);

fn who(principal: &Principal) -> Who {
    (principal.tenant_id.clone(), principal.subject_id.clone())
}

/// The registered keys of one server.
pub(super) struct SshKeys {
    plane: Arc<dyn Engine>,
    max_idle_s: f64,
    clock: SharedClock,
    /// One change at a time, or two that count the same keys would both fit.
    turn: Arc<AsyncMutex<()>>,
    /// The role each person last signed in with, and when that was written.
    seen: Mutex<HashMap<Who, (Role, f64)>>,
}

impl SshKeys {
    pub(super) fn new(plane: Arc<dyn Engine>, max_idle_days: i64, clock: SharedClock) -> Self {
        let days = u32::try_from(max_idle_days).unwrap_or(1);
        Self {
            plane,
            max_idle_s: f64::from(days) * f64::from(DAY_S),
            clock,
            turn: Arc::default(),
            seen: Mutex::default(),
        }
    }

    pub(super) fn now(&self) -> f64 {
        self.clock.wall()
    }

    /// Runs `work` in a transaction, which is kept if it succeeds. Once begun it
    /// ends, also when whoever asked for it has gone. The guard keeps the next
    /// one waiting.
    async fn transact<T, E>(
        &self,
        work: impl FnOnce(&mut dyn SshKeyStore) -> Result<T, E> + Send + 'static,
    ) -> Result<(T, OwnedMutexGuard<()>), E>
    where
        T: Send + 'static,
        E: From<ControlPlaneError> + Send + 'static,
    {
        let guard = Arc::clone(&self.turn).lock_owned().await;
        let plane = Arc::clone(&self.plane);
        let run = move || {
            let mut tx = plane.begin()?;
            let done = work(tx.ssh_key_store())?;
            tx.commit()?;
            Ok((done, guard))
        };
        match tokio::task::spawn_blocking(run).await {
            Ok(done) => done,
            // The runtime is shutting down, or the store panicked.
            Err(_) => Err(ControlPlaneError::Closed.into()),
        }
    }

    /// Why the key opens nothing now, if so.
    pub(super) fn why_refused(&self, record: Option<&SshKeyRecord>) -> Option<KeyRefusal> {
        why_refused(record, self.now(), self.max_idle_s)
    }

    /// Registers `key` for whoever signed in as `principal`.
    pub(super) async fn add_own(
        &self,
        principal: &Principal,
        key: PublicKeyLine,
        name: &str,
    ) -> Result<SshKeyRecord, AddError> {
        let subject = principal.subject_id.clone();
        let mut record = self.record(principal, key, name);
        record.subject_id = subject;
        self.add(record).await
    }

    /// Registers `key` for somebody in the tenant of `admin`.
    pub(super) async fn add_for(
        &self,
        admin: &Principal,
        key: PublicKeyLine,
        name: &str,
        given: Given,
    ) -> Result<SshKeyRecord, AddError> {
        let mut record = self.record(admin, key, name);
        let role = given.role.min(highest_role(admin));
        role.as_str().clone_into(&mut record.role);
        record.subject_id = given.subject_id;
        record.expires_at = Some(record.created_at + f64::from(given.expires_in_s));
        self.add(record).await
    }

    /// A key that stands for whoever registers it.
    fn record(&self, by: &Principal, key: PublicKeyLine, name: &str) -> SshKeyRecord {
        let now = self.now();
        SshKeyRecord {
            fingerprint: key.fingerprint,
            public_key: key.text,
            key_type: key.key_type,
            name: name.to_owned(),
            subject_id: by.subject_id.clone(),
            tenant_id: by.tenant_id.clone(),
            role: highest_role(by).as_str().to_owned(),
            created_at: now,
            created_by: by.subject_id.clone(),
            last_seen_at: now,
            last_used_at: None,
            expires_at: None,
        }
    }

    async fn add(&self, record: SshKeyRecord) -> Result<SshKeyRecord, AddError> {
        let work = move |keys: &mut dyn SshKeyStore| {
            if keys.get_ssh_key(&record.fingerprint)?.is_some() {
                return Err(AddError::Taken);
            }
            let theirs = keys.list_ssh_keys(record.tenant_id.as_deref(), Some(&record.subject_id));
            if theirs?.len() >= MAX_KEYS_PER_SUBJECT {
                return Err(AddError::TooManyForOne);
            }
            if keys.count_ssh_keys()? >= MAX_KEYS {
                return Err(AddError::TooMany);
            }
            keys.add_ssh_key(&record)?;
            Ok(record)
        };
        Ok(self.transact(work).await?.0)
    }

    /// The caller's own keys or, `as_admin`, all that they answer for: their
    /// tenant's, or everybody's if they have none.
    pub(super) async fn list_for(
        &self,
        caller: &Principal,
        as_admin: bool,
    ) -> Result<Vec<SshKeyRecord>, ControlPlaneError> {
        let (tenant_id, subject_id) = who(caller);
        let work = move |keys: &mut dyn SshKeyStore| {
            if as_admin && tenant_id.is_none() {
                return keys.list_every_ssh_key();
            }
            let subject = (!as_admin).then_some(subject_id.as_str());
            keys.list_ssh_keys(tenant_id.as_deref(), subject)
        };
        Ok(self.transact(work).await?.0)
    }

    /// Removes a key that is the caller's own or, `as_admin`, one that they
    /// answer for; `None` if there is none.
    pub(super) async fn remove(
        &self,
        fingerprint: &str,
        caller: &Principal,
        as_admin: bool,
    ) -> Result<Option<SshKeyRecord>, ControlPlaneError> {
        let (tenant_id, subject_id) = who(caller);
        let fingerprint = fingerprint.to_owned();
        let work = move |keys: &mut dyn SshKeyStore| {
            let record = keys.get_ssh_key(&fingerprint)?.filter(|record| {
                let is_of_tenant = record.tenant_id == tenant_id;
                is_of_tenant && record.subject_id == subject_id
                    || as_admin && (is_of_tenant || tenant_id.is_none())
            });
            if record.is_some() {
                keys.delete_ssh_key(&fingerprint)?;
            }
            Ok::<_, ControlPlaneError>(record)
        };
        Ok(self.transact(work).await?.0)
    }

    /// The key, and why it opens nothing if so. With `used` it is written down
    /// that it was used.
    pub(super) async fn look_up(
        &self,
        fingerprint: &str,
        used: bool,
    ) -> Result<Result<SshKeyRecord, (Option<SshKeyRecord>, KeyRefusal)>, ControlPlaneError> {
        let (now, max_idle_s) = (self.now(), self.max_idle_s);
        let fingerprint = fingerprint.to_owned();
        let work = move |keys: &mut dyn SshKeyStore| {
            let record = keys.get_ssh_key(&fingerprint)?;
            let refused = why_refused(record.as_ref(), now, max_idle_s);
            let mut record = match (record, refused) {
                (Some(record), None) => record,
                (record, refused) => {
                    return Ok(Err((record, refused.unwrap_or(KeyRefusal::Unknown))));
                }
            };
            if used {
                record.last_used_at = Some(now);
                keys.update_ssh_key(&record)?;
            }
            Ok::<_, ControlPlaneError>(Ok(record))
        };
        Ok(self.transact(work).await?.0)
    }

    /// The keys that there still are among `fingerprints`.
    pub(super) async fn look_up_all(
        &self,
        fingerprints: BTreeSet<String>,
    ) -> Result<HashMap<String, SshKeyRecord>, ControlPlaneError> {
        let work = move |keys: &mut dyn SshKeyStore| {
            let mut found = HashMap::new();
            for fingerprint in fingerprints {
                if let Some(record) = keys.get_ssh_key(&fingerprint)? {
                    found.insert(fingerprint, record);
                }
            }
            Ok::<_, ControlPlaneError>(found)
        };
        Ok(self.transact(work).await?.0)
    }

    /// Lets the keys of `principal` follow the person.
    ///
    /// A key that an admin gave somebody is only ever lowered to their role: it
    /// says what the admin allowed, and the person's rise does not widen it.
    pub(super) async fn signed_in(&self, principal: &Principal) -> Result<(), ControlPlaneError> {
        if !is_ordinary_sign_in(principal) {
            return Ok(());
        }
        let person = who(principal);
        let (role, now) = (highest_role(principal), self.now());
        let last = self.seen().get(&person).copied();
        if last.is_some_and(|(was, at)| was == role && now < at + SEEN_EVERY_S) {
            return Ok(());
        }
        let (tenant_id, subject_id) = person.clone();
        let work = move |keys: &mut dyn SshKeyStore| {
            for mut record in keys.list_ssh_keys(tenant_id.as_deref(), Some(&subject_id))? {
                let is_own = record.expires_at.is_none();
                let role = if is_own {
                    role
                } else {
                    role.min(role_of(&record))
                };
                role.as_str().clone_into(&mut record.role);
                record.last_seen_at = now;
                keys.update_ssh_key(&record)?;
            }
            Ok::<_, ControlPlaneError>(())
        };
        // Held until it is remembered, or an older sign-in might be the last.
        let ((), _turn) = self.transact(work).await?;
        let mut seen = self.seen();
        seen.insert(person, (role, now));
        if seen.len() > SEEN_MAX {
            let oldest = seen.iter().min_by(|a, b| a.1 .1.total_cmp(&b.1 .1));
            if let Some(oldest) = oldest.map(|(person, _)| person.clone()) {
                seen.remove(&oldest);
            }
        }
        Ok(())
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, HashMap<Who, (Role, f64)>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn why_refused(record: Option<&SshKeyRecord>, now: f64, max_idle_s: f64) -> Option<KeyRefusal> {
    let Some(record) = record else {
        return Some(KeyRefusal::Unknown);
    };
    match record.expires_at {
        Some(end) if now >= end => Some(KeyRefusal::Expired),
        None if now >= record.last_seen_at + max_idle_s => Some(KeyRefusal::Idle),
        _ => None,
    }
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
