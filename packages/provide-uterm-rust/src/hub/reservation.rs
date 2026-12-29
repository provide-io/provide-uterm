// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Per-worker reservations (Go `hub/lifecycle_reservation.go`).
//!
//! A transition that must do I/O with a worker (pause it, resume it, deliver
//! input) puts a [`Slot`] on the worker's state under the lock, releases the
//! lock, does the I/O and drops its [`Reservation`]. Every other transition of
//! that worker waits for the slot, so authorisation and delivery look atomic
//! although no lock is held across an `await`. Dropping the future of an
//! operation drops its reservation with it.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::{timeout_at, Instant};

use super::errors::HubError;
use super::registry::{HubState, WorkerRegistry};
use super::termhub::TermHub;

/// Longest a single operation may take, waiting included.
pub(super) const OPERATION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
struct LatchState {
    released: AtomicBool,
    notify: Notify,
}

/// A one-shot event any number of tasks can wait for.
#[derive(Debug, Clone, Default)]
pub(super) struct Latch(Arc<LatchState>);

impl Latch {
    pub(super) fn release(&self) {
        self.0.released.store(true, Ordering::Release);
        self.0.notify.notify_waiters();
    }

    pub(super) async fn wait(&self) {
        // Registered before the check, so a release in between is not missed.
        let mut notified = std::pin::pin!(self.0.notify.notified());
        notified.as_mut().enable();
        if !self.0.released.load(Ordering::Acquire) {
            notified.await;
        }
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Why a slot is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotKind {
    /// A hijack is being acquired: the session counts as taken.
    Acquire,
    /// Input is being delivered.
    Input,
    /// The worker is being resumed.
    Resume,
    /// A worker that has just connected is told of the lease that holds.
    Arrive,
}

/// A worker's reservation as its state records it.
#[derive(Debug, Clone)]
pub(super) struct Slot {
    pub(super) kind: SlotKind,
    pub(super) latch: Latch,
}

/// The point in time an operation gives up at.
#[derive(Debug, Clone, Copy)]
pub(super) struct Deadline(Instant);

impl Deadline {
    pub(super) fn operation() -> Self {
        Self(Instant::now() + OPERATION_TIMEOUT)
    }

    pub(super) async fn run<T>(self, future: impl Future<Output = T>) -> Result<T, HubError> {
        timeout_at(self.0, future)
            .await
            .map_err(|_| HubError::Timeout)
    }
}

/// Frees a worker's slot when dropped. Never drop it while holding the lock.
#[derive(Debug)]
pub(super) struct Reservation {
    registry: Arc<WorkerRegistry>,
    worker_id: String,
    latch: Latch,
}

impl Reservation {
    /// Whether the slot on the worker's current state is this one.
    pub(super) fn is_current(&self, state: &HubState) -> bool {
        state
            .workers
            .get(&self.worker_id)
            .and_then(|st| st.slot.as_ref())
            .is_some_and(|slot| slot.latch.same(&self.latch))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        {
            let mut state = self.registry.lock();
            if self.is_current(&state) {
                if let Some(st) = state.workers.get_mut(&self.worker_id) {
                    st.slot = None;
                }
            }
        }
        self.latch.release();
    }
}

/// What an attempt at a transition found.
pub(super) enum Step<T> {
    /// The worker is reserved: try again once this is released.
    Wait(Latch),
    /// Finished, no I/O to do.
    Done(T),
    /// Committed; keep the worker reserved for the I/O that follows.
    Hold(SlotKind, T),
}

impl TermHub {
    /// Runs `work` to its end even when the caller stops waiting. A client that
    /// hangs up must not leave a worker paused halfway through a transition.
    pub(super) async fn shielded<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> Result<T, HubError> {
        tokio::spawn(work).await.map_err(|_| HubError::Interrupted)
    }

    /// Runs `attempt` under the lock until it does not have to wait. It gets
    /// the tables and the monotonic time.
    pub(super) async fn transition<T>(
        &self,
        worker_id: &str,
        deadline: Deadline,
        mut attempt: impl FnMut(&mut HubState, f64) -> Step<T>,
    ) -> Result<(T, Option<Reservation>), HubError> {
        loop {
            let now = self.monotonic();
            let latch = {
                let mut state = self.registry.lock();
                match attempt(&mut state, now) {
                    Step::Wait(latch) => latch,
                    Step::Done(value) => return Ok((value, None)),
                    Step::Hold(kind, value) => {
                        let latch = Latch::default();
                        if let Some(st) = state.workers.get_mut(worker_id) {
                            st.slot = Some(Slot {
                                kind,
                                latch: latch.clone(),
                            });
                        }
                        drop(state);
                        let reservation = Reservation {
                            registry: Arc::clone(&self.registry),
                            worker_id: worker_id.to_owned(),
                            latch,
                        };
                        return Ok((value, Some(reservation)));
                    }
                }
            };
            deadline.run(latch.wait()).await?;
        }
    }
}
