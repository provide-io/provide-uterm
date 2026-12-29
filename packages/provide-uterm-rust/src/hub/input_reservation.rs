// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input from whoever holds the session (Go `hub/input_reservation.go`).
//!
//! Ownership is checked and the worker reserved in one step, so the session
//! cannot change hands between the check and the delivery.

use std::sync::{Mutex, PoisonError};

use super::approvals::ApprovalRequest;
use super::encode::kind;
use super::errors::OwnedInputDenied;
use super::eventbus::Event;
use super::models::WorkerTermState;
use super::reservation::{Deadline, Reservation, SlotKind, Step};
use super::rest_input::holds_rest_lease;
use super::router_broadcast::WorkerSend;
use super::socket::{BrowserConn, WorkerConn};
use super::termhub::TermHub;

/// On what grounds input is sent.
#[derive(Clone)]
pub(super) enum InputClaim {
    /// By a browser, optionally only if ownership has not changed since the
    /// generation was read.
    Browser {
        ws: BrowserConn,
        generation: Option<u64>,
    },
    /// By the holder of a REST lease, optionally only if ownership is still of
    /// this generation.
    Rest {
        hijack_id: String,
        generation: Option<u64>,
    },
}

impl InputClaim {
    fn holds(&self, st: &WorkerTermState, now: f64) -> bool {
        match self {
            Self::Browser { ws, generation } => {
                generation.is_none_or(|g| g == st.ownership_generation)
                    && st.browsers.contains_key(ws)
                    && st.can_send_input(ws, now)
            }
            Self::Rest {
                hijack_id,
                generation,
            } => {
                generation.is_none_or(|g| g == st.ownership_generation)
                    && holds_rest_lease(st, hijack_id, now)
            }
        }
    }

    fn denied(&self) -> OwnedInputDenied {
        match self {
            Self::Browser { .. } => OwnedInputDenied::NotOwner,
            Self::Rest { .. } => OwnedInputDenied::InvalidHijack,
        }
    }
}

/// A worker reserved for the holder of a claim. Dropping it lets others in.
pub(super) struct ReservedWorker {
    worker: WorkerConn,
    is_tunnel: bool,
    source: Option<BrowserConn>,
    /// Commands to announce once the worker is free again: removing a dead
    /// browser waits for the reservation, so the holder must not wait for a
    /// broadcast.
    deferred: Mutex<Vec<ApprovalRequest>>,
    _reservation: Option<Reservation>,
}

impl ReservedWorker {
    /// Has `held` announced after the reservation.
    pub(super) fn defer(&self, held: ApprovalRequest) {
        self.deferred
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(held);
    }

    /// Frees the worker and returns what is to be announced.
    pub(super) fn finish(self) -> Vec<ApprovalRequest> {
        self.deferred
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl TermHub {
    /// Checks a claim and reserves the worker for it. Extends the claimant's
    /// dashboard lease.
    pub(super) async fn reserve_input(
        &self,
        worker_id: &str,
        claim: &InputClaim,
    ) -> Result<ReservedWorker, OwnedInputDenied> {
        let (reserved, reservation) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done(Err(claim.denied()));
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                if !claim.holds(st, now) {
                    return Step::Done(Err(claim.denied()));
                }
                let Some(worker) = st.worker_ws.clone() else {
                    return Step::Done(Err(OwnedInputDenied::NoWorker));
                };
                if let InputClaim::Browser { ws, .. } = claim {
                    self.extend_owner(st, ws, now);
                }
                Step::Hold(SlotKind::Input, Ok((worker, st.is_tunnel_worker)))
            })
            .await
            .map_err(|_| OwnedInputDenied::Cancelled)?;
        let (worker, is_tunnel) = reserved?;
        Ok(ReservedWorker {
            worker,
            is_tunnel,
            source: match claim {
                InputClaim::Browser { ws, .. } => Some(ws.clone()),
                InputClaim::Rest { .. } => None,
            },
            deferred: Mutex::default(),
            _reservation: reservation,
        })
    }

    pub(super) async fn send_reserved(
        &self,
        worker_id: &str,
        reserved: &ReservedWorker,
        msg: &Event,
    ) -> Result<(), OwnedInputDenied> {
        if let (Some(source), "input") = (&reserved.source, kind(msg)) {
            self.record_keystroke(source);
        }
        match self
            .deliver(worker_id, &reserved.worker, reserved.is_tunnel, msg)
            .await
        {
            WorkerSend::Sent => {
                self.touch_activity(worker_id);
                Ok(())
            }
            WorkerSend::Unsupported => Err(OwnedInputDenied::Unsupported),
            WorkerSend::Failed => Err(OwnedInputDenied::SendFailed),
        }
    }

    async fn send_owned(
        &self,
        worker_id: &str,
        claim: InputClaim,
        msg: &Event,
    ) -> Result<(), OwnedInputDenied> {
        let (hub, id, msg) = (self.clone(), worker_id.to_owned(), msg.clone());
        self.shielded(async move {
            let reserved = hub.reserve_input(&id, &claim).await?;
            hub.send_reserved(&id, &reserved, &msg).await
        })
        .await
        .unwrap_or(Err(OwnedInputDenied::Cancelled))
    }

    /// Sends `msg` to the worker if `ws` may type, and, with a `generation`
    /// from [`browser_input_fence`](Self::browser_input_fence), only if
    /// ownership has not changed since.
    ///
    /// # Errors
    /// [`OwnedInputDenied`] says why it was not delivered.
    pub async fn send_browser_owned_input(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        generation: Option<u64>,
        msg: &Event,
    ) -> Result<(), OwnedInputDenied> {
        let ws = ws.clone();
        self.send_owned(worker_id, InputClaim::Browser { ws, generation }, msg)
            .await
    }

    /// Sends `msg` to the worker for the holder of REST lease `hijack_id`,
    /// returning when the lease lapses.
    ///
    /// # Errors
    /// [`OwnedInputDenied`] says why it was not delivered.
    pub async fn send_rest_owned_input(
        &self,
        worker_id: &str,
        hijack_id: &str,
        msg: &Event,
    ) -> Result<f64, OwnedInputDenied> {
        let claim = InputClaim::Rest {
            hijack_id: hijack_id.to_owned(),
            generation: None,
        };
        self.send_owned(worker_id, claim, msg).await?;
        Ok(self.get_fresh_hijack_expiry(worker_id, hijack_id, self.monotonic()))
    }
}
