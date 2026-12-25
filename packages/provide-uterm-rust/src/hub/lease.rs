// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading and extending leases (Go `hub/lease.go`).
//!
//! A worker has two lease slots: one for a dashboard browser and one for a REST
//! client. Acquiring needs both to be free or lapsed, so at most one is live.
//! A lapsed lease stays in its slot until the expiry sweep announces its end,
//! but it can no longer be used, extended or revived.
//!
//! The hub does not judge who may hijack: callers check for the admin role
//! before they acquire on behalf of a browser.

use std::sync::Arc;

use serde_json::json;

use super::encode::object;
use super::errors::InputModeDenied;
use super::eventbus::Event;
use super::models::{event_seq, HijackSession, WorkerTermState};
use super::reservation::{Deadline, SlotKind, Step};
use super::socket::BrowserConn;
use super::store::clamp_lease;
use super::termhub::TermHub;
use crate::bridge::InputMode;

/// Which leases of `st` have lapsed by `now`: `(browser, rest)`.
#[must_use]
pub fn compute_lease_expirations(st: &WorkerTermState, now: f64) -> (bool, bool) {
    let (rest, browser) = st.lease().expire(now);
    (browser, rest)
}

/// What a REST client polling for events gets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HijackEvents {
    /// Events after the requested sequence number, oldest first.
    pub rows: Vec<Arc<Event>>,
    /// Sequence number of the newest event.
    pub latest_seq: u64,
    /// Sequence number of the oldest event still kept.
    pub min_event_seq: u64,
    /// When the lease lapses, in monotonic seconds.
    pub fresh_expires: f64,
}

impl TermHub {
    /// Runs `read` on the state of `worker_id`.
    pub(super) fn with_worker<T>(
        &self,
        worker_id: &str,
        read: impl FnOnce(&mut WorkerTermState, f64) -> T,
    ) -> Option<T> {
        let now = self.monotonic();
        let mut state = self.registry.lock();
        state.workers.get_mut(worker_id).map(|st| read(st, now))
    }

    /// Extends whatever live dashboard lease `worker_id` has, by the
    /// configured time or `lease_s` (1 to 600), returning its new end.
    #[allow(clippy::must_use_candidate)] // called for its effect as well
    pub fn touch_hijack_owner(&self, worker_id: &str, lease_s: Option<i64>) -> Option<f64> {
        self.with_worker(worker_id, |st, now| {
            st.is_dashboard_hijack_active(now).then(|| {
                let expires_at = self.dashboard_expiry(now, lease_s);
                st.hijack_owner_expires_at = Some(expires_at);
                expires_at
            })
        })?
    }

    /// Extends the dashboard lease of `ws`, returning its new end, or `None`
    /// when `ws` does not hold the session.
    #[allow(clippy::must_use_candidate)] // called for its effect as well
    pub fn touch_if_owner(&self, worker_id: &str, ws: &BrowserConn) -> Option<f64> {
        self.with_worker(worker_id, |st, now| self.extend_owner(st, ws, now))?
    }

    /// Extends the lease of `ws` if it holds one.
    pub(super) fn extend_owner(
        &self,
        st: &mut WorkerTermState,
        ws: &BrowserConn,
        now: f64,
    ) -> Option<f64> {
        st.is_dashboard_owner(ws, now).then(|| {
            let expires_at = self.dashboard_expiry(now, None);
            st.hijack_owner_expires_at = Some(expires_at);
            expires_at
        })
    }

    /// Whether `ws` holds the session.
    #[must_use]
    pub fn is_current_dashboard_owner(&self, worker_id: &str, ws: &BrowserConn) -> bool {
        self.with_worker(worker_id, |st, now| st.is_dashboard_owner(ws, now))
            .unwrap_or(false)
    }

    /// Extends a REST lease by `lease_s` (1 to 14 400), returning its new end.
    /// `None` when the lease does not exist, has lapsed or belongs to another
    /// owner.
    #[must_use]
    pub fn extend_hijack_lease(
        &self,
        worker_id: &str,
        hijack_id: &str,
        owner: &str,
        lease_s: i64,
    ) -> Option<f64> {
        let extended = self.with_worker(worker_id, |st, now| {
            let session = st
                .hijack_session
                .as_mut()
                .filter(|s| s.is_held_by(hijack_id) && s.is_live(now))?;
            if session.owner != owner {
                return Some(None);
            }
            session.last_heartbeat = now;
            session.lease_expires_at = now + f64::from(clamp_lease(lease_s));
            Some(Some(session.lease_expires_at))
        })??;
        if extended.is_none() {
            Self::log().warn(&format!(
                "hijack_heartbeat_denied_owner_mismatch worker_id={worker_id}"
            ));
            self.metric("hijack_heartbeat_denied_owner_mismatch", 1);
        }
        extended
    }

    /// When the REST lease `hijack_id` lapses, or `fallback` when it is gone.
    #[must_use]
    pub fn get_fresh_hijack_expiry(&self, worker_id: &str, hijack_id: &str, fallback: f64) -> f64 {
        self.with_worker(worker_id, |st, _| {
            st.hijack_session
                .as_ref()
                .filter(|s| s.is_held_by(hijack_id))
                .map(|s| s.lease_expires_at)
        })
        .flatten()
        .unwrap_or(fallback)
    }

    /// The live REST lease `hijack_id`.
    pub(super) fn live_rest_session(
        &self,
        worker_id: &str,
        hijack_id: &str,
    ) -> Option<HijackSession> {
        self.with_worker(worker_id, |st, now| {
            st.hijack_session
                .as_ref()
                .filter(|s| s.is_held_by(hijack_id) && s.is_live(now))
                .cloned()
        })?
    }

    /// Whether `hijack_id` is a live REST lease.
    #[must_use]
    pub fn check_hijack_valid(&self, worker_id: &str, hijack_id: &str) -> bool {
        self.live_rest_session(worker_id, hijack_id).is_some()
    }

    /// Whether anyone holds the session.
    #[must_use]
    pub fn check_still_hijacked(&self, worker_id: &str) -> bool {
        self.with_worker(worker_id, |st, now| st.is_hijacked(now))
            .unwrap_or(false)
    }

    /// Whether the session is in open input mode.
    #[must_use]
    pub fn is_input_open_mode(&self, worker_id: &str) -> bool {
        self.with_worker(worker_id, |st, _| st.input_mode == InputMode::Open)
            .unwrap_or(false)
    }

    /// Up to `limit` events after `after_seq`, for the holder of `session`.
    #[must_use]
    pub fn get_hijack_events_data(
        &self,
        worker_id: &str,
        session: &HijackSession,
        after_seq: u64,
        limit: usize,
    ) -> HijackEvents {
        self.with_worker(worker_id, |st, _| HijackEvents {
            rows: st
                .events
                .iter()
                .filter(|event| event_seq(event) > after_seq)
                .take(limit)
                .cloned()
                .collect(),
            latest_seq: st.event_seq,
            min_event_seq: st.min_event_seq,
            fresh_expires: st
                .hijack_session
                .as_ref()
                .filter(|s| s.is_held_by(&session.hijack_id))
                .map_or(session.lease_expires_at, |s| s.lease_expires_at),
        })
        .unwrap_or_else(|| HijackEvents {
            fresh_expires: session.lease_expires_at,
            ..HijackEvents::default()
        })
    }

    /// Whether `ws` may type now. Extends its lease if it holds one.
    #[must_use]
    pub fn prepare_browser_input(&self, worker_id: &str, ws: &BrowserConn) -> bool {
        self.with_worker(worker_id, |st, now| {
            self.extend_owner(st, ws, now);
            st.can_send_input(ws, now)
        })
        .unwrap_or(false)
    }

    /// The ownership generation under which `ws` may type, or `None` when it
    /// may not. Extends its lease if it holds one. Input sent with the generation
    /// is refused once ownership has changed.
    #[must_use]
    pub fn browser_input_fence(&self, worker_id: &str, ws: &BrowserConn) -> Option<u64> {
        self.with_worker(worker_id, |st, now| {
            let acquiring = matches!(&st.slot, Some(slot) if slot.kind == SlotKind::Acquire);
            if acquiring || !st.browsers.contains_key(ws) || !st.can_send_input(ws, now) {
                return None;
            }
            self.extend_owner(st, ws, now);
            Some(st.ownership_generation)
        })?
    }

    /// Changes who may type, by decision of an authenticated caller, and tells
    /// the browsers. A worker's hello can later not lower the decision.
    ///
    /// # Errors
    /// [`InputModeDenied`] when the worker is unknown or `open` is asked for
    /// while somebody holds the session.
    pub async fn set_input_mode(
        &self,
        worker_id: &str,
        mode: InputMode,
    ) -> Result<(), InputModeDenied> {
        let (changed, _) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done(Err(InputModeDenied::NotFound));
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                if mode == InputMode::Open && st.is_hijacked(now) {
                    return Step::Done(Err(InputModeDenied::ActiveHijack));
                }
                st.input_mode = mode;
                st.input_mode_set_by_operator = true;
                Step::Done(Ok(()))
            })
            .await
            .map_err(|_| InputModeDenied::Cancelled)?;
        changed?;
        let msg = object(json!({
            "type": "input_mode_changed", "input_mode": mode.as_str(), "ts": self.wall(),
        }));
        // Not terminal content, so no policy is asked and nothing can fail.
        let _ = self.broadcast(worker_id, &msg).await;
        self.broadcast_hijack_state(worker_id).await;
        Ok(())
    }
}
