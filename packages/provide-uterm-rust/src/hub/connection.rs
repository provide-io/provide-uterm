// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Worker connections (Go `hub/connection.go` and
//! `hub/connection_hijack.go`).

use std::time::Duration;

use serde_json::json;
use tokio::time::timeout;

use super::encode::object;
use super::errors::{HubError, WebSocketRejection};
use super::eventbus::Event;
use super::lease_acquire::pause_for;
use super::models::{Arrival, WorkerTermState};
use super::reservation::{Deadline, SlotKind, Step};
use super::socket::WorkerConn;
use super::termhub::TermHub;
use crate::bridge::{InputMode, WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON};
use crate::frames::{make_worker_disconnected_frame, Frame as _};

/// Longest wait for a socket to close.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

impl TermHub {
    /// Whether `client_id` may acquire a hijack over REST now. Takes a token.
    #[must_use]
    pub fn allow_rest_acquire_for(&self, client_id: &str) -> bool {
        let allowed = self.limiter().allow_rest_acquire(client_id);
        if !allowed {
            Self::log().warn("rate_limit.triggered limit_type=rest_acquire");
        }
        allowed
    }

    /// Whether `client_id` may send over REST now. Takes a token.
    #[must_use]
    pub fn allow_rest_send_for(&self, client_id: &str) -> bool {
        let allowed = self.limiter().allow_rest_send(client_id);
        if !allowed {
            Self::log().warn("rate_limit.triggered limit_type=rest_send");
        }
        allowed
    }

    /// [`TermHub::register_arrived`] for one that arrives now.
    ///
    /// # Errors
    /// As there.
    pub async fn register_worker(
        &self,
        worker_id: &str,
        ws: &WorkerConn,
        is_tunnel: bool,
    ) -> Result<bool, HubError> {
        self.register_arrived(worker_id, ws, is_tunnel, Arrival::now())
            .await
    }

    /// Makes `ws` the connection of `worker_id`, replacing any that arrived
    /// before it, which is told so and closed. A REST lease survives a
    /// worker's reconnect; a dashboard lease or a lapsed one does not. Returns
    /// whether a hijack ended that way, so the browsers need telling.
    ///
    /// # Errors
    /// [`HubError::Rejected`] when the hub is full or a connection that arrived
    /// later stands, [`HubError::Timeout`] when another transition took too
    /// long. Close the connection then.
    pub async fn register_arrived(
        &self,
        worker_id: &str,
        ws: &WorkerConn,
        is_tunnel: bool,
        arrival: Arrival,
    ) -> Result<bool, HubError> {
        let max_workers = self.config().max_workers;
        let wall = self.wall();
        let (registered, reservation) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let full = state.workers.len() >= max_workers;
                if full && !state.workers.contains_key(worker_id) {
                    let full = WebSocketRejection::policy("worker capacity exceeded");
                    return Step::Done(Err(full));
                }
                let st = state
                    .workers
                    .entry(worker_id.to_owned())
                    .or_insert_with(|| WorkerTermState::new(now));
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                if st.worker_ws.is_some() && arrival < st.worker_arrival {
                    return Step::Done(Err(WebSocketRejection::replaced()));
                }
                let mut lease = st.lease();
                let has_expired = lease.expire(now) != (false, false);
                let pause = pause_for(&lease, wall).filter(|_| !is_tunnel);
                let is_idle = lease.is_idle();
                if has_expired {
                    st.apply_lease(lease);
                }
                if pause.is_some() {
                    // Nobody takes, uses or ends a lease until it has been told.
                    return Step::Hold(SlotKind::Arrive, Ok((false, None, pause)));
                }
                let replaced = st.let_stand(ws, arrival, is_tunnel);
                Step::Done(Ok((has_expired && is_idle, replaced, None)))
            })
            .await?;
        let (lease_ended, mut replaced, pause) = registered?;
        if let Some(pause) = pause {
            // One that is gone already ends soon.
            let _ = self.deliver(worker_id, ws, false, &pause).await;
            let mut state = self.registry.lock();
            // The lease keeps the state while it is reserved.
            if let Some(st) = state.workers.get_mut(worker_id) {
                replaced = st.let_stand(ws, arrival, false);
            }
        }
        drop(reservation);
        if let Some(replaced) = replaced {
            // Not waited for: a peer that is gone answers no close.
            self.spawn_background(async move {
                let (code, reason) = (WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON);
                let _ = timeout(CLOSE_TIMEOUT, replaced.socket().close(code, reason)).await;
            });
        }
        Self::log().info(&format!(
            "session.registered worker_id={worker_id} session_type=worker"
        ));
        self.emit_telemetry(
            "session.registered",
            worker_id,
            None,
            None,
            object(json!({"session_type": "worker"})),
        )
        .await;
        Ok(lease_ended)
    }

    /// Whether `ws` is the current connection of `worker_id`.
    #[must_use]
    pub fn is_active_worker(&self, worker_id: &str, ws: &WorkerConn) -> bool {
        self.with_worker(worker_id, |st, _| st.worker_ws.as_ref() == Some(ws))
            .unwrap_or(false)
    }

    /// Whether a later connection of `worker_id` took the place of `ws`.
    #[must_use]
    pub fn is_replaced(&self, worker_id: &str, ws: &WorkerConn) -> bool {
        self.with_worker(worker_id, |st, _| {
            st.worker_ws.as_ref().is_some_and(|current| current != ws)
        })
        .unwrap_or(false)
    }

    /// Whether a worker is connected as `worker_id`.
    #[must_use]
    pub fn has_worker_socket(&self, worker_id: &str) -> bool {
        self.with_worker(worker_id, |st, _| st.worker_ws.is_some())
            .unwrap_or(false)
    }

    /// Whether the connected worker has announced itself.
    #[must_use]
    pub fn has_worker_hello(&self, worker_id: &str) -> bool {
        self.with_worker(worker_id, |st, _| {
            st.worker_ws.is_some() && st.hello_applied
        })
        .unwrap_or(false)
    }

    /// Changes whether the worker speaks the binary tunnel protocol.
    pub fn set_worker_tunnel_flag(&self, worker_id: &str, is_tunnel: bool) {
        self.with_worker(worker_id, |st, _| st.is_tunnel_worker = is_tunnel);
    }

    /// Applies what a worker announced about itself. A worker may raise the
    /// input mode to `hijack`; it may lower it to `open` only while nobody holds
    /// the session and no authenticated caller has decided on `hijack`. Returns
    /// whether the mode was applied.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn set_worker_hello(
        &self,
        worker_id: &str,
        mode: InputMode,
        protocol_version: Option<i64>,
    ) -> Result<bool, HubError> {
        if let Some(version) = protocol_version {
            Self::log().info(&format!(
                "worker_hello_protocol worker_id={worker_id} version={version}"
            ));
            if version < 1 {
                Self::log().warn(&format!(
                    "worker_hello_legacy_protocol worker_id={worker_id} version={version}"
                ));
            }
        }
        let (applied, _) = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done(None);
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                st.hello_applied = true;
                let lowers = mode == InputMode::Open && st.input_mode == InputMode::Hijack;
                if lowers && (st.input_mode_set_by_operator || st.is_hijacked(now)) {
                    return Step::Done(Some(false));
                }
                if mode != st.input_mode {
                    // The mode is the worker's now, no longer the caller's.
                    st.input_mode_set_by_operator = false;
                }
                st.input_mode = mode;
                if protocol_version.is_some() {
                    st.protocol_version = protocol_version;
                }
                Step::Done(Some(true))
            })
            .await?;
        if applied == Some(false) {
            Self::log().warn(&format!("worker_hello_mode_blocked worker_id={worker_id}"));
        }
        Ok(applied == Some(true))
    }

    /// Keep only this agent's terminal text for late viewers. An explicit
    /// snapshot replaces the baseline. Ordinary output stays a single event.
    pub(crate) fn remember_terminal(&self, id: &str, agent: &WorkerConn, text: &str) -> bool {
        const LIMIT: usize = 32_768;
        let ts = self.wall();
        self.with_worker(id, |st, _| {
            if !st.is_tunnel_worker || st.worker_ws.as_ref() != Some(agent) {
                return false;
            }
            let previous = st
                .last_snapshot
                .as_ref()
                .and_then(|s| s.get("screen"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            // Scan only the suffix, even when the last snapshot was large.
            let mut suffix = text
                .chars()
                .rev()
                .chain(previous.chars().rev())
                .take(LIMIT)
                .collect::<Vec<_>>();
            suffix.reverse();
            let screen: String = suffix.into_iter().collect();
            let snapshot = object(json!({"type":"snapshot", "screen":screen, "ts":ts}));
            st.last_snapshot = Some(std::sync::Arc::new(snapshot));
            true
        })
        .unwrap_or(false)
    }

    /// Replaces the stored snapshot, without an event. Browsers get the
    /// snapshots of [`commit_snapshot_event`](Self::commit_snapshot_event).
    pub fn update_last_snapshot(&self, worker_id: &str, snapshot: Event) {
        let snapshot = std::sync::Arc::new(snapshot);
        self.with_worker(worker_id, |st, _| st.last_snapshot = Some(snapshot));
    }

    /// Forgets the connection `ws` and every lease on its worker. Returns
    /// `None` when `ws` was replaced already, otherwise whether somebody held
    /// the session.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn deregister_worker(
        &self,
        worker_id: &str,
        ws: &WorkerConn,
    ) -> Result<Option<bool>, HubError> {
        let detached = self
            .detach_current_worker(worker_id, |current| current == ws)
            .await?;
        if let (Some(_), Some(bus)) = (&detached, self.event_bus()) {
            bus.close_worker(worker_id);
        }
        Ok(detached.map(|(_, was_hijacked)| was_hijacked))
    }

    async fn detach_current_worker(
        &self,
        worker_id: &str,
        applies: impl Fn(&WorkerConn) -> bool,
    ) -> Result<Option<(WorkerConn, bool)>, HubError> {
        let (detached, _) = self
            .transition(worker_id, Deadline::operation(), |state, _| {
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done(None);
                };
                if !st.worker_ws.as_ref().is_some_and(&applies) {
                    return Step::Done(None);
                }
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                let was_hijacked = st.clear_leases();
                if st.is_tunnel_worker {
                    st.last_snapshot = None;
                }
                st.turns.clear();
                st.cancel_screen_timer();
                Step::Done(st.worker_ws.take().map(|ws| (ws, was_hijacked)))
            })
            .await?;
        Ok(detached)
    }

    /// Closes the connection of `worker_id`, ends every lease and tells the
    /// browsers. Returns whether a worker was connected.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn disconnect_worker(&self, worker_id: &str) -> Result<bool, HubError> {
        let (hub, id) = (self.clone(), worker_id.to_owned());
        self.shielded(async move { hub.close_worker(&id).await })
            .await?
    }

    async fn close_worker(&self, worker_id: &str) -> Result<bool, HubError> {
        let Some((ws, was_hijacked)) = self.detach_current_worker(worker_id, |_| true).await?
        else {
            return Ok(false);
        };
        if !matches!(
            timeout(CLOSE_TIMEOUT, ws.socket().close(1000, "")).await,
            Ok(Ok(()))
        ) {
            Self::log().debug(&format!(
                "disconnect_worker_close_failed worker_id={worker_id}"
            ));
        }
        let frame = make_worker_disconnected_frame(worker_id, Some(self.wall()));
        // Not terminal content, so no policy is asked and nothing can fail.
        let _ = self
            .broadcast(worker_id, &frame.to_payload().unwrap_or_default())
            .await;
        if was_hijacked {
            self.notify_hijack_changed(worker_id, false, None);
            self.broadcast_hijack_state(worker_id).await;
        }
        if let Some(bus) = self.event_bus() {
            bus.close_worker(worker_id);
        }
        self.prune_if_idle(worker_id);
        Ok(true)
    }

    /// Forgets `worker_id` when nothing is connected and nobody holds it.
    pub fn prune_if_idle(&self, worker_id: &str) {
        if self.registry.pop_if_idle(worker_id) {
            Self::log().debug(&format!("pruned_idle_worker worker_id={worker_id}"));
        }
    }

    /// Workers without browsers that have been inactive for more than
    /// `timeout_s` seconds, with their last activity, sorted by id.
    #[must_use]
    pub fn get_idle_candidates(&self, timeout_s: f64) -> Vec<(String, f64)> {
        let now = self.monotonic();
        let mut idle: Vec<(String, f64)> = {
            let state = self.registry.lock();
            state
                .workers
                .iter()
                .filter(|(_, st)| st.browsers.is_empty() && now - st.last_activity_at > timeout_s)
                .map(|(id, st)| (id.clone(), st.last_activity_at))
                .collect()
        };
        idle.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        idle
    }
}
