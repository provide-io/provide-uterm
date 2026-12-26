// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Taking and giving back a session (Go `hub/lease_acquire.go` and
//! `hub/termhub_lease_facade.go`).
//!
//! Taking a session means pausing its worker, which is I/O. The session is
//! reserved under the lock, the worker is paused without it, and the lease is
//! written only if the same worker is still connected.

use serde_json::json;

use super::encode::{object, resume_frame};
use super::errors::{HijackDenied, HubError};
use super::eventbus::Event;
use super::models::{HijackLease, HijackSession, WorkerTermState};
use super::registry::HubState;
use super::reservation::{Deadline, SlotKind, Step};
use super::router_broadcast::WorkerSend;
use super::socket::{BrowserConn, WorkerConn};
use super::store::clamp_lease;
use super::termhub::TermHub;
use crate::bridge::InputMode;

/// Longest hijack id accepted.
const MAX_HIJACK_ID_LEN: usize = 128;

/// A REST client's request for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestHijackRequest {
    /// Label of the client.
    pub owner: String,
    /// How long the lease runs, in seconds (1 to 14 400).
    pub lease_s: i64,
    /// The new lease's secret id.
    pub hijack_id: String,
    /// Authenticated subject asking.
    pub acquired_by: Option<String>,
}

/// What giving a session back did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Release {
    /// Whether the caller held the session.
    pub released: bool,
    /// Whether that left the session free, so the worker must run on.
    pub needs_resume: bool,
    /// Whether a REST client holds the session now.
    pub rest_active: bool,
    /// Whether the worker was told to run on.
    pub resume_sent: bool,
}

fn pause_frame(owner: &str, ts: f64) -> Event {
    object(json!({
        "type": "control", "action": "pause", "owner": owner, "lease_s": 0, "ts": ts,
    }))
}

fn rest_pause_frame(owner: &str, hijack_id: &str, ts: f64) -> Event {
    let mut pause = pause_frame(owner, ts);
    pause.shift_remove("lease_s");
    pause.insert("hijack_id".to_owned(), hijack_id.into());
    pause
}

/// What tells a worker that connects under `lease` to pause, if anybody has it.
pub(super) fn pause_for(lease: &HijackLease, ts: f64) -> Option<Event> {
    match &lease.session {
        Some(session) => Some(rest_pause_frame(&session.owner, &session.hijack_id, ts)),
        None => lease.ws.as_ref().map(|_| pause_frame("dashboard", ts)),
    }
}

/// Whether the session is free, and if so its worker, and whether that is a
/// tunnel. A caller about to pause the worker is refused in open mode.
fn check_free(
    state: &HubState,
    worker_id: &str,
    now: f64,
    will_pause: bool,
) -> Step<Result<(WorkerConn, bool), HijackDenied>> {
    let refuse = |reason| Step::Done(Err(reason));
    let Some(st) = state.workers.get(worker_id) else {
        return refuse(HijackDenied::NoWorker);
    };
    let Some(worker) = st.worker_ws.clone() else {
        return refuse(HijackDenied::NoWorker);
    };
    match &st.slot {
        Some(slot) if slot.kind == SlotKind::Acquire => {
            return refuse(HijackDenied::AlreadyHijacked)
        }
        Some(slot) => return Step::Wait(slot.latch.clone()),
        None => {}
    }
    if will_pause && st.input_mode == InputMode::Open {
        return refuse(HijackDenied::OpenMode);
    }
    if st.is_hijacked(now) {
        return refuse(HijackDenied::AlreadyHijacked);
    }
    Step::Hold(SlotKind::Acquire, Ok((worker, st.is_tunnel_worker)))
}

impl TermHub {
    /// Pauses the reserved worker, then writes the lease with `grant`. A tunnel
    /// has no agent that could pause: its lease only says who alone may type.
    async fn pause_and_grant<T>(
        &self,
        worker_id: &str,
        pause: Event,
        grant: impl Fn(&mut WorkerTermState, f64) -> Result<T, HijackDenied>,
    ) -> Result<T, HijackDenied> {
        let (worker, reservation) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                check_free(state, worker_id, now, true)
            })
            .await
            .map_err(|_| HijackDenied::Cancelled)?;
        let (worker, is_tunnel) = worker?;
        if !is_tunnel && self.deliver(worker_id, &worker, false, &pause).await != WorkerSend::Sent {
            return Err(HijackDenied::NoWorker);
        }
        let now = self.monotonic();
        let granted = {
            let mut state = self.registry.lock();
            if !reservation.as_ref().is_some_and(|r| r.is_current(&state)) {
                return Err(HijackDenied::NoWorker);
            }
            state
                .workers
                .get_mut(worker_id)
                .filter(|st| st.worker_ws.as_ref() == Some(&worker))
                .map_or(Err(HijackDenied::NoWorker), |st| grant(st, now))
        };
        if granted.is_err() {
            self.resume_reserved(worker_id, "dashboard", self.wall())
                .await;
        }
        granted
    }

    /// Takes the session for a REST client.
    ///
    /// # Errors
    /// [`HijackDenied`] says why not.
    pub async fn try_acquire_rest_hijack(
        &self,
        worker_id: &str,
        request: RestHijackRequest,
    ) -> Result<HijackSession, HijackDenied> {
        let hijack_id_len = request.hijack_id.len();
        if hijack_id_len == 0 || hijack_id_len > MAX_HIJACK_ID_LEN {
            return Err(HijackDenied::InvalidHijackId);
        }
        let (hub, worker_id) = (self.clone(), worker_id.to_owned());
        self.shielded(async move { hub.acquire_rest(&worker_id, request).await })
            .await
            .unwrap_or(Err(HijackDenied::Cancelled))
    }

    async fn acquire_rest(
        &self,
        worker_id: &str,
        request: RestHijackRequest,
    ) -> Result<HijackSession, HijackDenied> {
        let lease_s = clamp_lease(request.lease_s);
        let pause = rest_pause_frame(&request.owner, &request.hijack_id, self.wall());
        let session = self
            .pause_and_grant(worker_id, pause, |st, now| {
                let session = HijackSession {
                    hijack_id: request.hijack_id.clone(),
                    owner: request.owner.clone(),
                    lease_expires_at: now + f64::from(lease_s),
                    acquired_at: now,
                    last_heartbeat: now,
                    acquired_by: request.acquired_by.clone(),
                };
                st.hijack_session = Some(session.clone());
                st.bump_generation();
                Ok(session)
            })
            .await?;
        Self::log().info(&format!(
            "terminal.hijack.acquired worker_id={worker_id} hijack_type=rest lease_s={lease_s}"
        ));
        self.emit_telemetry(
            "hijack.acquired",
            worker_id,
            Some(&session.owner),
            None,
            object(json!({"hijack_type": "rest", "lease_s": lease_s})),
        )
        .await;
        Ok(session)
    }

    /// Pauses the worker and takes the session for `ws`.
    ///
    /// # Errors
    /// [`HijackDenied`] says why not.
    pub async fn acquire_ws_hijack_and_pause(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
    ) -> Result<(), HijackDenied> {
        let (hub, worker_id, ws) = (self.clone(), worker_id.to_owned(), ws.clone());
        self.shielded(async move {
            let pause = pause_frame("dashboard", hub.wall());
            hub.pause_and_grant(&worker_id, pause, |st, now| hub.grant_ws(st, &ws, now))
                .await?;
            hub.announce_ws_acquired(&worker_id).await;
            Ok(())
        })
        .await
        .unwrap_or(Err(HijackDenied::Cancelled))
    }

    /// Gives `ws` the lease, unless it disconnected meanwhile.
    fn grant_ws(
        &self,
        st: &mut WorkerTermState,
        ws: &BrowserConn,
        now: f64,
    ) -> Result<(), HijackDenied> {
        if !st.browsers.contains_key(ws) {
            return Err(HijackDenied::Cancelled);
        }
        st.set_owner(ws, self.dashboard_expiry(now, None));
        Ok(())
    }

    async fn announce_ws_acquired(&self, worker_id: &str) {
        let lease_s = self.dashboard_hijack_lease_s();
        Self::log().info(&format!(
            "terminal.hijack.acquired worker_id={worker_id} hijack_type=dashboard lease_s={lease_s}"
        ));
        self.emit_telemetry(
            "hijack.acquired",
            worker_id,
            None,
            None,
            object(json!({"hijack_type": "dashboard", "lease_s": lease_s})),
        )
        .await;
    }

    /// Takes the session for `ws` without pausing the worker, for a caller that
    /// has. Open input mode does not refuse it.
    ///
    /// # Errors
    /// [`HijackDenied`] says why not.
    pub async fn try_acquire_ws_hijack(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
    ) -> Result<(), HijackDenied> {
        let (granted, _) = self
            .transition(
                worker_id,
                Deadline::operation(),
                |state, now| match check_free(state, worker_id, now, false) {
                    Step::Hold(_, Ok(_)) => Step::Done(
                        state
                            .workers
                            .get_mut(worker_id)
                            .map_or(Err(HijackDenied::NoWorker), |st| self.grant_ws(st, ws, now)),
                    ),
                    Step::Hold(_, Err(e)) | Step::Done(Err(e)) => Step::Done(Err(e)),
                    Step::Done(Ok(_)) => Step::Done(Ok(())),
                    Step::Wait(latch) => Step::Wait(latch),
                },
            )
            .await
            .map_err(|_| HijackDenied::Cancelled)?;
        granted?;
        self.announce_ws_acquired(worker_id).await;
        Ok(())
    }

    /// Takes the session back for a browser resuming after a reconnect: only
    /// in hijack mode and only if nobody took it meanwhile. The caller then
    /// pauses the worker. `Err(true)` means somebody else holds it.
    ///
    /// # Errors
    /// Whether a competing owner is the reason.
    pub async fn try_reclaim_hijack(&self, worker_id: &str, ws: &BrowserConn) -> Result<(), bool> {
        let (reclaimed, _) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done(Err(false));
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                if st.is_hijacked(now) {
                    return Step::Done(Err(true));
                }
                if st.worker_ws.is_none()
                    || st.input_mode == InputMode::Open
                    || st.hijack_owner.is_some()
                {
                    return Step::Done(Err(false));
                }
                Step::Done(self.grant_ws(st, ws, now).map_err(|_| false))
            })
            .await
            .map_err(|_| false)?;
        reclaimed
    }

    /// Tells the worker this task has reserved to run on.
    pub(super) async fn resume_reserved(&self, worker_id: &str, owner: &str, ts: f64) -> bool {
        self.send_worker(worker_id, &resume_frame(owner, ts), None)
            .await
    }

    /// Ends a lease with `end`, which returns `None` when there is nothing to
    /// end and otherwise the owner to name in the resume frame. If no lease is
    /// left the worker is resumed before anyone can take it again.
    async fn release_lease(
        &self,
        worker_id: &str,
        end: impl Fn(&mut WorkerTermState, f64) -> Option<String> + Send,
        applies: impl Fn(&WorkerTermState, f64) -> bool + Send,
        resume: bool,
    ) -> Result<Release, HubError> {
        let ((mut release, owner), reservation) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done((Release::default(), String::new()));
                };
                let untouched = Release {
                    rest_active: st.has_valid_rest_lease(now),
                    ..Release::default()
                };
                if !applies(st, now) {
                    return Step::Done((untouched, String::new()));
                }
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                let Some(owner) = end(st, now) else {
                    return Step::Done((untouched, String::new()));
                };
                st.bump_generation();
                let release = Release {
                    released: true,
                    needs_resume: !st.is_hijacked(now),
                    rest_active: st.has_valid_rest_lease(now),
                    resume_sent: false,
                };
                if release.needs_resume && resume {
                    Step::Hold(SlotKind::Resume, (release, owner))
                } else {
                    Step::Done((release, owner))
                }
            })
            .await?;
        if reservation.is_some() {
            release.resume_sent = self.resume_reserved(worker_id, &owner, self.wall()).await;
        }
        drop(reservation);
        Ok(release)
    }

    async fn release_ws(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        resume: bool,
    ) -> Result<Release, HubError> {
        let (hub, id, ws) = (self.clone(), worker_id.to_owned(), ws.clone());
        self.shielded(async move {
            let release = hub
                .release_lease(
                    &id,
                    |st, _| {
                        st.clear_owner();
                        Some("dashboard".to_owned())
                    },
                    |st, now| st.is_dashboard_owner(&ws, now),
                    resume,
                )
                .await?;
            if release.released {
                Self::log().info(&format!(
                    "terminal.hijack.released worker_id={id} hijack_type=dashboard"
                ));
                hub.emit_telemetry(
                    "hijack.released",
                    &id,
                    None,
                    None,
                    object(json!({"hijack_type": "dashboard"})),
                )
                .await;
            }
            Ok(release)
        })
        .await?
    }

    /// Gives back the session `ws` holds and resumes the worker if nobody else
    /// holds it.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn release_ws_hijack(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
    ) -> Result<Release, HubError> {
        self.release_ws(worker_id, ws, true).await
    }

    /// As [`release_ws_hijack`](Self::release_ws_hijack), leaving it to the
    /// caller to resume the worker.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn try_release_ws_hijack(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
    ) -> Result<Release, HubError> {
        self.release_ws(worker_id, ws, false).await
    }

    async fn release_rest(
        &self,
        worker_id: &str,
        hijack_id: &str,
        resume: bool,
    ) -> Result<Release, HubError> {
        let (hub, id, hijack_id) = (self.clone(), worker_id.to_owned(), hijack_id.to_owned());
        self.shielded(async move {
            hub.release_lease(
                &id,
                |st, _| st.hijack_session.take().map(|s| s.owner),
                |st, _| {
                    st.hijack_session
                        .as_ref()
                        .is_some_and(|s| s.is_held_by(&hijack_id))
                },
                resume,
            )
            .await
        })
        .await?
    }

    /// Gives back a REST lease and resumes the worker if nobody else holds the
    /// session. Works on a lapsed lease too, until the expiry sweep.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn release_rest_hijack_and_resume(
        &self,
        worker_id: &str,
        hijack_id: &str,
    ) -> Result<Release, HubError> {
        self.release_rest(worker_id, hijack_id, true).await
    }

    /// As [`release_rest_hijack_and_resume`](Self::release_rest_hijack_and_resume),
    /// leaving it to the caller to resume the worker.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn release_rest_hijack(
        &self,
        worker_id: &str,
        hijack_id: &str,
    ) -> Result<Release, HubError> {
        self.release_rest(worker_id, hijack_id, false).await
    }

    /// Ends every lease on `worker_id`, resumes the worker and tells the
    /// browsers. Returns whether anyone held the session.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn force_release_hijack(&self, worker_id: &str) -> Result<bool, HubError> {
        let (hub, id) = (self.clone(), worker_id.to_owned());
        self.shielded(async move {
            let release = hub
                .release_lease(
                    &id,
                    |st, _| {
                        let session = st.hijack_session.take();
                        st.clear_owner();
                        Some(session.map_or_else(|| "server-forced".to_owned(), |s| s.owner))
                    },
                    |st, now| st.hijack_session.is_some() || st.is_dashboard_hijack_active(now),
                    true,
                )
                .await?;
            if release.released {
                hub.notify_hijack_changed(&id, false, None);
                hub.broadcast_hijack_state(&id).await;
            }
            Ok(release.released)
        })
        .await?
    }
}

/// Details of a lifecycle event.
pub(super) fn hijack_type(kind: &str) -> Event {
    object(json!({"hijack_type": kind}))
}
