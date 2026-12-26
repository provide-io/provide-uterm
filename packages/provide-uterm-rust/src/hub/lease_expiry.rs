// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Leases that end by themselves (Go `hub/lease_expiry.go`).

use super::errors::HubError;
use super::eventbus::Event;
use super::lease_acquire::hijack_type;
use super::models::HijackSession;
use super::reservation::{Deadline, SlotKind, Step};
use super::socket::BrowserConn;
use super::termhub::TermHub;

impl TermHub {
    /// Ends the lapsed leases of `worker_id`: resumes the worker if none is
    /// left, records and announces the end. Returns whether any had lapsed.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn cleanup_expired_hijack(&self, worker_id: &str) -> Result<bool, HubError> {
        // Every REST call comes through here; most find nothing to do.
        let lapsed = self
            .with_worker(worker_id, |st, now| st.lease().expire(now))
            .unwrap_or_default();
        if lapsed == (false, false) {
            return Ok(false);
        }
        let (hub, id) = (self.clone(), worker_id.to_owned());
        self.shielded(async move { hub.expire_leases(&id).await })
            .await?
    }

    async fn expire_leases(&self, worker_id: &str) -> Result<bool, HubError> {
        let ((rest, dashboard, now), reservation) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let nothing = Step::Done((false, false, now));
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return nothing;
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                let mut lease = st.lease();
                let (rest, dashboard) = lease.expire(now);
                if !rest && !dashboard {
                    return nothing;
                }
                let idle = lease.is_idle();
                st.apply_lease(lease);
                if idle {
                    Step::Hold(SlotKind::Resume, (rest, dashboard, now))
                } else {
                    Step::Done((rest, dashboard, now))
                }
            })
            .await?;
        if !rest && !dashboard {
            return Ok(false);
        }
        self.metric("hijack_lease_expiries_total", 1);
        if reservation.is_some() && self.resume_reserved(worker_id, "lease-expired", now).await {
            self.notify_hijack_changed(worker_id, false, None);
        }
        drop(reservation);
        for (lapsed, kind, event) in [
            (rest, "rest", "hijack_lease_expired"),
            (dashboard, "dashboard", "hijack_owner_expired"),
        ] {
            if lapsed {
                self.append_event(worker_id, event, Event::new());
                Self::log().info(&format!(
                    "terminal.hijack.expired worker_id={worker_id} hijack_type={kind}"
                ));
                self.emit_telemetry("hijack.expired", worker_id, None, None, hijack_type(kind))
                    .await;
            }
        }
        self.broadcast_hijack_state(worker_id).await;
        self.prune_if_idle(worker_id);
        Ok(true)
    }

    /// The live REST lease `hijack_id`, after ending lapsed ones.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn get_rest_session(
        &self,
        worker_id: &str,
        hijack_id: &str,
    ) -> Result<Option<HijackSession>, HubError> {
        self.cleanup_expired_hijack(worker_id).await?;
        Ok(self.live_rest_session(worker_id, hijack_id))
    }

    /// Forgets browsers whose sockets failed. If one held the session its lease
    /// ends and the worker is resumed. Returns whether that ended the hijack,
    /// so the other browsers need telling.
    ///
    /// The browsers' resume tokens and quota slots stay until their own
    /// disconnect cleanup.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn remove_dead_browsers(
        &self,
        worker_id: &str,
        dead: Vec<BrowserConn>,
    ) -> Result<bool, HubError> {
        let (hub, id) = (self.clone(), worker_id.to_owned());
        self.shielded(async move { hub.drop_browsers(&id, &dead).await })
            .await?
    }

    async fn drop_browsers(&self, worker_id: &str, dead: &[BrowserConn]) -> Result<bool, HubError> {
        let ((), reservation) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done(());
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                let mut owner_died = false;
                for ws in dead {
                    st.awaiting_screen.remove(ws);
                    st.browsers.remove(ws);
                    if st.is_dashboard_owner(ws, now) {
                        st.clear_owner();
                        owner_died = true;
                    }
                    if let Some(record) = state.browsers.get_mut(ws) {
                        record.reset();
                    }
                }
                if owner_died && !st.has_valid_rest_lease(now) {
                    Step::Hold(SlotKind::Resume, ())
                } else {
                    Step::Done(())
                }
            })
            .await?;
        let ended = reservation.is_some();
        if ended
            && self
                .resume_reserved(worker_id, "dead-socket", self.wall())
                .await
        {
            self.notify_hijack_changed(worker_id, false, None);
        }
        drop(reservation);
        Ok(ended)
    }
}
