// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Single-writer hijack arbitration: acquire, heartbeat, release.

use std::fmt;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq as _;
use thiserror::Error;

use super::lock;

const MIN_LEASE_S: i64 = 1;
const MAX_LEASE_S: u64 = 3600;

/// Monotonic time since the process first asked.
fn monotonic() -> Duration {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed()
}

fn clamp_lease(lease_s: i64) -> Duration {
    Duration::from_secs(lease_s.max(MIN_LEASE_S).unsigned_abs().min(MAX_LEASE_S))
}

/// A hijack lease. Times are monotonic, since an arbitrary start.
#[derive(Clone, PartialEq, Eq)]
pub struct HijackSession {
    /// The secret that proves the lease.
    pub hijack_id: String,
    /// Self-declared display label of the holder.
    pub owner: String,
    /// When the lease lapses.
    pub lease_expires_at: Duration,
    /// When it was acquired.
    pub acquired_at: Duration,
    /// When it was last refreshed.
    pub last_heartbeat: Duration,
    /// Authenticated subject that acquired it, unlike `owner`; `None` when
    /// unauthenticated.
    pub acquired_by: Option<String>,
    /// Highest snapshot sequence served to this lease, so that "fresh" means
    /// newer than what the holder has seen.
    pub last_served_event_seq: u64,
}

/// Holding the id is holding the lease, so it is left out.
impl fmt::Debug for HijackSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HijackSession")
            .field("owner", &self.owner)
            .field("lease_expires_at", &self.lease_expires_at)
            .finish_non_exhaustive()
    }
}

impl HijackSession {
    /// Compares in constant time: the id is a bearer secret.
    fn is_held_by(&self, hijack_id: &str) -> bool {
        self.hijack_id.as_bytes().ct_eq(hijack_id.as_bytes()).into()
    }
}

/// Why a lease operation was refused. The text is the wire's error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LeaseError {
    /// Somebody else holds the lease.
    #[error("already_hijacked")]
    AlreadyHijacked,
    /// There is no lease.
    #[error("not_hijacked")]
    NotHijacked,
    /// The id is not the lease's.
    #[error("hijack_id_mismatch")]
    HijackIdMismatch,
    /// The owner is not the lease's.
    #[error("owner_mismatch")]
    OwnerMismatch,
}

/// A refused operation, with the lease that stands.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{reason}")]
pub struct Refusal {
    /// Why.
    pub reason: LeaseError,
    /// The current lease, if any. It carries the holder's id: do not echo it
    /// to whoever was refused.
    pub session: Option<Box<HijackSession>>,
}

/// An acquired lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The new lease.
    pub session: HijackSession,
    /// Whether the same owner already held one.
    pub is_renewal: bool,
}

/// Single-writer hijack arbitration for one worker session.
///
/// Every timed method has an `_at` form taking the time, for tests and for
/// callers with their own clock.
#[derive(Debug, Default)]
pub struct HijackCoordinator {
    slot: Mutex<Option<HijackSession>>,
}

impl HijackCoordinator {
    /// An idle coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The live lease. Reading never clears a lapsed one.
    #[must_use]
    pub fn session(&self) -> Option<HijackSession> {
        self.session_at(monotonic())
    }

    /// As [`session`](Self::session), at `now`.
    #[must_use]
    pub fn session_at(&self, now: Duration) -> Option<HijackSession> {
        let slot = lock(&self.slot);
        slot.as_ref().filter(|s| s.lease_expires_at > now).cloned()
    }

    /// Acquires the lease for `lease_s` seconds, held to 1..=3600.
    ///
    /// The same owner renews it, always under a fresh id.
    ///
    /// # Errors
    ///
    /// [`LeaseError::AlreadyHijacked`] while another owner holds it.
    pub fn acquire(&self, owner: &str, lease_s: i64) -> Result<Grant, Refusal> {
        self.acquire_at(owner, lease_s, monotonic())
    }

    /// As [`acquire`](Self::acquire), at `now`.
    ///
    /// # Errors
    ///
    /// As [`acquire`](Self::acquire).
    pub fn acquire_at(&self, owner: &str, lease_s: i64, now: Duration) -> Result<Grant, Refusal> {
        let mut slot = lock(&self.slot);
        slot.take_if(|s| s.lease_expires_at <= now);
        if let Some(active) = slot.as_ref().filter(|s| s.owner != owner) {
            return Err(Refusal {
                reason: LeaseError::AlreadyHijacked,
                session: Some(Box::new(active.clone())),
            });
        }
        let is_renewal = slot.is_some();
        let session = HijackSession {
            hijack_id: uuid::Uuid::new_v4().to_string(),
            owner: owner.to_owned(),
            lease_expires_at: now.saturating_add(clamp_lease(lease_s)),
            acquired_at: now,
            last_heartbeat: now,
            acquired_by: None,
            last_served_event_seq: 0,
        };
        *slot = Some(session.clone());
        Ok(Grant {
            session,
            is_renewal,
        })
    }

    /// Extends the lease to `lease_s` seconds from now. The owner is checked
    /// when given.
    ///
    /// # Errors
    ///
    /// When there is no live lease, or the id or owner is not its.
    pub fn heartbeat(
        &self,
        hijack_id: &str,
        lease_s: i64,
        owner: Option<&str>,
    ) -> Result<HijackSession, Refusal> {
        self.heartbeat_at(hijack_id, lease_s, owner, monotonic())
    }

    /// As [`heartbeat`](Self::heartbeat), at `now`.
    ///
    /// # Errors
    ///
    /// As [`heartbeat`](Self::heartbeat).
    pub fn heartbeat_at(
        &self,
        hijack_id: &str,
        lease_s: i64,
        owner: Option<&str>,
        now: Duration,
    ) -> Result<HijackSession, Refusal> {
        let mut slot = lock(&self.slot);
        slot.take_if(|s| s.lease_expires_at <= now);
        let active = matching(&mut slot, hijack_id)?;
        if owner.is_some_and(|owner| owner != active.owner) {
            return Err(Refusal {
                reason: LeaseError::OwnerMismatch,
                session: Some(Box::new(active.clone())),
            });
        }
        active.lease_expires_at = now.saturating_add(clamp_lease(lease_s));
        active.last_heartbeat = now;
        Ok(active.clone())
    }

    /// Releases the lease. A lapsed one can still be released by its id.
    ///
    /// # Errors
    ///
    /// When there is no lease or the id is not its.
    pub fn release(&self, hijack_id: &str) -> Result<(), Refusal> {
        let mut slot = lock(&self.slot);
        matching(&mut slot, hijack_id)?;
        *slot = None;
        Ok(())
    }

    /// Whether `hijack_id` holds the live lease.
    #[must_use]
    pub fn can_send_input(&self, hijack_id: &str) -> bool {
        self.can_send_input_at(hijack_id, monotonic())
    }

    /// As [`can_send_input`](Self::can_send_input), at `now`.
    #[must_use]
    pub fn can_send_input_at(&self, hijack_id: &str, now: Duration) -> bool {
        self.session_at(now)
            .is_some_and(|s| s.is_held_by(hijack_id))
    }
}

/// The lease in `slot`, when `hijack_id` is its id.
fn matching<'a>(
    slot: &'a mut Option<HijackSession>,
    hijack_id: &str,
) -> Result<&'a mut HijackSession, Refusal> {
    let refuse = |reason, session| Err(Refusal { reason, session });
    match slot {
        Some(active) if !active.is_held_by(hijack_id) => {
            refuse(LeaseError::HijackIdMismatch, Some(Box::new(active.clone())))
        }
        Some(active) => Ok(active),
        None => refuse(LeaseError::NotHijacked, None),
    }
}
