// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Requests waiting for a human's decision (Go `hub/approvals.go`).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::clock::SharedClock;
use super::socket::BrowserConn;

/// Seconds a decided request stays readable after its expiry.
const PRUNE_TTL_S: f64 = 3600.0;

/// Most requests kept. The reference has no limit.
pub const MAX_APPROVAL_REQUESTS: usize = 10_000;

/// Where a request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApprovalStatus {
    /// Waiting.
    Pending,
    /// Approved; the command is being delivered.
    Resolving,
    /// Delivered.
    Approved,
    /// Turned down.
    Rejected,
    /// Approved but not delivered.
    Refused,
    /// Nobody decided in time.
    Timeout,
}

impl ApprovalStatus {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Resolving => "resolving",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Refused => "refused",
            Self::Timeout => "timeout",
        }
    }
}

/// A held command.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequest {
    /// Id clients refer to it by.
    pub id: String,
    /// Worker the command is for.
    pub worker_id: String,
    /// Who typed it.
    pub submitter_id: String,
    /// The tenant within which that is a name.
    pub submitter_tenant_id: Option<String>,
    /// The command.
    pub command: String,
    /// Where it stands.
    pub status: ApprovalStatus,
    /// Wall time it was created.
    pub created_at: f64,
    /// Wall time it lapses.
    pub expires_at: f64,
    /// Fan-out group, for a fan-out command.
    pub group_id: Option<String>,
    /// Whether it is a fan-out command.
    pub is_fanout: bool,
    /// The sessions a held fan-out would type in, where it is announced.
    pub worker_ids: Vec<String>,
    /// Identity assigned by the store. Acting on a request takes its revision,
    /// so nobody acts on a later request that reuses the id.
    pub revision: u64,
    /// The browser that typed it. Never sent to clients.
    pub origin_browser: Option<BrowserConn>,
    /// The ownership generation it was typed under. Never sent to clients.
    pub origin_generation: Option<u64>,
}

/// Why a request was not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ApprovalAddError {
    /// The id is taken.
    #[error("approval request id already exists")]
    DuplicateId,
    /// [`MAX_APPROVAL_REQUESTS`] undecided requests are waiting.
    #[error("too many approval requests")]
    Full,
}

/// [`InMemoryApprovalStore::finalize`] was asked for another status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("approval resolution must finalize as approved or refused")]
pub struct InvalidFinalStatus;

type Listener = Arc<dyn Fn(&ApprovalRequest) + Send + Sync>;

#[derive(Default)]
struct Requests {
    by_id: HashMap<String, ApprovalRequest>,
    next_revision: u64,
    /// Expired and not yet announced.
    expired: Vec<ApprovalRequest>,
    listeners: Vec<Listener>,
}

impl Requests {
    fn expire(&mut self, id: &str) {
        if let Some(request) = self.by_id.get_mut(id) {
            request.status = ApprovalStatus::Timeout;
            self.expired.push(request.clone());
        }
    }
}

/// Keeps approval requests in memory. Records are copied in and out.
///
/// Its lock is a leaf: nothing is called and no other lock is taken under it.
pub struct InMemoryApprovalStore {
    requests: Mutex<Requests>,
    clock: SharedClock,
}

impl fmt::Debug for InMemoryApprovalStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryApprovalStore")
            .finish_non_exhaustive()
    }
}

impl InMemoryApprovalStore {
    /// An empty store; requests expire by the wall time of `clock`.
    #[must_use]
    pub fn new(clock: SharedClock) -> Self {
        Self {
            requests: Mutex::default(),
            clock,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Requests> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores a request and returns its revision.
    ///
    /// # Errors
    /// [`ApprovalAddError`] when the id is taken or the store is full.
    pub fn add(&self, request: ApprovalRequest) -> Result<u64, ApprovalAddError> {
        let mut requests = self.lock();
        if requests.by_id.contains_key(&request.id) {
            return Err(ApprovalAddError::DuplicateId);
        }
        if requests.by_id.len() >= MAX_APPROVAL_REQUESTS {
            let decided = requests
                .by_id
                .values()
                .filter(|r| {
                    !matches!(
                        r.status,
                        ApprovalStatus::Pending | ApprovalStatus::Resolving
                    )
                })
                .min_by_key(|r| r.revision)
                .map(|r| r.id.clone())
                .ok_or(ApprovalAddError::Full)?;
            requests.by_id.remove(&decided);
        }
        requests.next_revision += 1;
        let revision = requests.next_revision;
        requests.by_id.insert(
            request.id.clone(),
            ApprovalRequest {
                revision,
                ..request
            },
        );
        Ok(revision)
    }

    /// The request with this id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<ApprovalRequest> {
        self.lock().by_id.get(id).cloned()
    }

    /// Every pending request, oldest first.
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<ApprovalRequest> {
        let mut pending: Vec<_> = self
            .lock()
            .by_id
            .values()
            .filter(|r| r.status == ApprovalStatus::Pending)
            .cloned()
            .collect();
        pending.sort_unstable_by_key(|r| r.revision);
        pending
    }

    /// Moves a pending request to `status` and returns it. Only one caller
    /// ever gets it, which makes a decision take effect once. A request whose
    /// time is up expires instead.
    pub fn claim(
        &self,
        id: &str,
        revision: u64,
        status: ApprovalStatus,
    ) -> Option<ApprovalRequest> {
        let now = self.clock.wall();
        let mut requests = self.lock();
        let request = requests
            .by_id
            .get_mut(id)
            .filter(|r| r.revision == revision && r.status == ApprovalStatus::Pending)?;
        if request.expires_at > now {
            request.status = status;
            return Some(request.clone());
        }
        requests.expire(id);
        None
    }

    /// Ends the delivery of a claimed request.
    ///
    /// Returns whether the request was still being resolved.
    ///
    /// # Errors
    /// [`InvalidFinalStatus`] unless `status` is approved or refused.
    pub fn finalize(
        &self,
        id: &str,
        revision: u64,
        status: ApprovalStatus,
    ) -> Result<bool, InvalidFinalStatus> {
        if !matches!(status, ApprovalStatus::Approved | ApprovalStatus::Refused) {
            return Err(InvalidFinalStatus);
        }
        let mut requests = self.lock();
        let request = requests
            .by_id
            .get_mut(id)
            .filter(|r| r.revision == revision && r.status == ApprovalStatus::Resolving);
        Ok(request.map(|r| r.status = status).is_some())
    }

    /// Calls `listener` for each request that expires, from
    /// [`cleanup_expired`](Self::cleanup_expired) or
    /// [`notify_expired`](Self::notify_expired). Listeners cannot be removed.
    pub fn subscribe_expired(&self, listener: impl Fn(&ApprovalRequest) + Send + Sync + 'static) {
        self.lock().listeners.push(Arc::new(listener));
    }

    /// Expires pending requests past their time, forgets decided ones an hour
    /// past theirs, then does what [`notify_expired`](Self::notify_expired)
    /// does.
    pub fn cleanup_expired(&self) -> Vec<ApprovalRequest> {
        let now = self.clock.wall();
        {
            let mut requests = self.lock();
            let mut lapsed: Vec<(u64, String)> = requests
                .by_id
                .values()
                .filter(|r| r.status == ApprovalStatus::Pending && r.expires_at < now)
                .map(|r| (r.revision, r.id.clone()))
                .collect();
            lapsed.sort_unstable();
            requests.by_id.retain(|_, r| {
                r.status == ApprovalStatus::Pending || r.expires_at + PRUNE_TTL_S >= now
            });
            for (_, id) in &lapsed {
                requests.expire(id);
            }
        }
        self.notify_expired()
    }

    /// Announces expired requests to the listeners, each once, and returns
    /// them.
    pub fn notify_expired(&self) -> Vec<ApprovalRequest> {
        let (expired, listeners) = {
            let mut requests = self.lock();
            (
                std::mem::take(&mut requests.expired),
                requests.listeners.clone(),
            )
        };
        for request in &expired {
            for listener in &listeners {
                listener(request);
            }
        }
        expired
    }
}
