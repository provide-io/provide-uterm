// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fan-out to browsers and sends to workers (Go `hub/router_broadcast.go`).

use std::sync::Arc;
use std::time::Duration;

use crate::serverconfig::JoinScreenTimeout;
use futures_util::future::join_all;
use serde_json::Value;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::encode::{encode_browser_frame, encode_typed, encode_worker_frame, kind};
use super::errors::HubError;
use super::eventbus::Event;
use super::ext::Role;
use super::models::WorkerTermState;
use super::router_events::is_current_snapshot;
use super::router_redaction::is_content;
use super::socket::{BrowserConn, SocketError, WorkerConn};
use super::termhub::TermHub;
use super::waiting::HIJACK_STATE;
use crate::deckmux::{
    MSG_CONTROL_TRANSFER, MSG_PRESENCE_LEAVE, MSG_PRESENCE_SYNC, MSG_PRESENCE_UPDATE,
};
use crate::frames::{make_hijack_state_frame, HijackStateFrame};

const SCREEN_QUESTION_PREFIX: &str = "join:";
const SCREEN_QUESTION_LOST_S: f64 = 5.0;

/// Longest wait for one socket to take one frame.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// What became of a message for a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkerSend {
    Sent,
    /// A tunnel worker has no use for it.
    Unsupported,
    Failed,
}

/// Whether the browser is one that `msg` is for. All that says who is in the
/// session, or who types in it from elsewhere, is for the people of its tenant,
/// and not for whoever only watches it.
fn is_for(ws: &BrowserConn, msg: &Event) -> bool {
    let of_the_people = matches!(
        kind(msg),
        MSG_PRESENCE_SYNC
            | MSG_PRESENCE_UPDATE
            | MSG_PRESENCE_LEAVE
            | MSG_CONTROL_TRANSFER
            | "fanout_input"
            | "approval_resolved"
    );
    !of_the_people || is_of_the_people(ws)
}

/// Whether the browser does more than watch a session of another tenant.
fn is_of_the_people(ws: &BrowserConn) -> bool {
    !ws.socket().only_watches()
}

/// Sends to one browser, waiting no longer than the limit.
pub(super) async fn send_to_browser(ws: &BrowserConn, payload: &str) -> Result<(), SocketError> {
    timeout(SEND_TIMEOUT, ws.socket().send_text(payload))
        .await
        .unwrap_or_else(|_| Err(SocketError("send timed out".to_owned())))
}

/// The hijack state `st` as `ws` sees it.
fn hijack_state_for(
    hub: &TermHub,
    st: &WorkerTermState,
    ws: &BrowserConn,
    now: f64,
) -> HijackStateFrame {
    let dashboard = st.is_dashboard_hijack_active(now);
    let rest = st.hijack_session.as_ref().filter(|s| s.is_live(now));
    let owner = if st.is_dashboard_owner(ws, now) {
        Some("me")
    } else if dashboard || rest.is_some() {
        Some("other")
    } else {
        None
    };
    let expires_at = rest.map_or(st.hijack_owner_expires_at, |s| Some(s.lease_expires_at));
    make_hijack_state_frame(
        owner.is_some(),
        owner.map(str::to_owned),
        expires_at.map(|at| hub.mono_to_wall(at)),
        st.input_mode.as_str(),
    )
}

impl TermHub {
    /// Sends `msg` to every browser of `worker_id`, redacting terminal content
    /// for each role. Browsers that cannot be reached are removed.
    ///
    /// # Errors
    /// When an output policy cannot be decided; nobody is sent anything then.
    pub async fn broadcast(&self, worker_id: &str, msg: &Event) -> Result<(), HubError> {
        self.broadcast_while(worker_id, msg, |ws| is_for(ws, msg), |_| true)
            .await
    }

    /// Broadcasts what is no output of the session but said to its people.
    ///
    /// # Errors
    /// As [`broadcast`](Self::broadcast).
    pub(super) async fn broadcast_to_the_people(
        &self,
        worker_id: &str,
        msg: &Event,
    ) -> Result<(), HubError> {
        self.broadcast_while(worker_id, msg, is_of_the_people, |_| true)
            .await
    }

    /// Requests a fresh screen for a new or lagging browser. One answer
    /// serves all browsers that joined while the question was in flight.
    pub async fn request_screen_for(&self, worker_id: &str, browser: &BrowserConn) {
        let target = self.with_worker(worker_id, |st, now| {
            let worker = st.worker_ws.clone()?;
            if st.is_tunnel_worker || !st.browsers.contains_key(browser) {
                return None;
            }
            st.awaiting_screen.insert(browser.clone());
            if st
                .screen_asked_at
                .is_some_and(|then| now - then < SCREEN_QUESTION_LOST_S)
            {
                return None;
            }
            st.cancel_screen_timer();
            st.screen_asked_at = Some(now);
            if self.config().join_screen_timeout != JoinScreenTimeout::Keep {
                st.screen_timer = Some(CancellationToken::new());
            }
            Some((worker, st.screen_timer.clone()))
        });
        if let Some(Some((worker, timer))) = target {
            self.ask_for_screen(worker_id, &worker).await;
            if let Some(timer) = timer {
                let hub = self.clone();
                let id = worker_id.to_owned();
                let deadline =
                    tokio::time::Instant::now() + Duration::from_secs_f64(SCREEN_QUESTION_LOST_S);
                self.spawn_background(async move {
                    tokio::select! {
                        () = timer.cancelled() => (),
                        () = tokio::time::sleep_until(deadline) => hub.screen_timeout(&id, &worker, &timer).await,
                    }
                });
            }
        }
    }

    async fn ask_for_screen(&self, worker_id: &str, worker: &WorkerConn) {
        let id = format!("{SCREEN_QUESTION_PREFIX}{}", self.new_id());
        let msg = Event::from_iter([
            ("type".to_owned(), "snapshot_req".into()),
            ("req_id".to_owned(), id.into()),
            ("ts".to_owned(), self.wall().into()),
        ]);
        self.deliver(worker_id, worker, false, &msg).await;
    }

    async fn screen_timeout(&self, id: &str, worker: &WorkerConn, timer: &CancellationToken) {
        let current =
            |st: &WorkerTermState| !timer.is_cancelled() && st.worker_ws.as_ref() == Some(worker);
        let mode = self.config().join_screen_timeout;
        let waiting = self.with_worker(id, |st, now| {
            if !current(st) || st.awaiting_screen.is_empty() {
                return None;
            }
            if mode == JoinScreenTimeout::Retry {
                st.screen_asked_at = Some(now);
            }
            Some(st.awaiting_screen.clone())
        });
        let Some(Some(viewers)) = waiting else {
            return;
        };
        match mode {
            JoinScreenTimeout::Retry => self.ask_for_screen(id, worker).await,
            JoinScreenTimeout::Warn => {
                let msg = Event::from_iter([
                    ("type".to_owned(), "error".into()),
                    (
                        "message".to_owned(),
                        "The worker has not sent its current screen.".into(),
                    ),
                ]);
                let _ = self
                    .broadcast_while(id, &msg, |ws| viewers.contains(ws), current)
                    .await;
            }
            JoinScreenTimeout::Keep => {}
        }
    }

    /// Routes a worker's rebuilt screen. Only ordinary snapshots advance
    /// the timeline or wake a lease holder waiting for a new screen.
    ///
    /// # Errors
    /// As [`broadcast`](Self::broadcast).
    pub async fn receive_snapshot(
        &self,
        worker_id: &str,
        worker: &WorkerConn,
        snapshot: &Event,
        request: Option<&str>,
    ) -> Result<(), HubError> {
        if !request.is_some_and(|id| id.starts_with(SCREEN_QUESTION_PREFIX)) {
            if let Some(committed) = self.commit_snapshot_event(worker_id, snapshot, worker) {
                self.broadcast_snapshot(worker_id, &committed, worker)
                    .await?;
            }
            return Ok(());
        }
        let current = |st: &WorkerTermState| st.worker_ws.as_ref() == Some(worker);
        let waiting = self.with_worker(worker_id, |st, _| {
            if !current(st) {
                return None;
            }
            st.cancel_screen_timer();
            st.screen_asked_at = None;
            Some(std::mem::take(&mut st.awaiting_screen))
        });
        if let Some(Some(viewers)) = waiting {
            self.broadcast_while(worker_id, snapshot, |ws| viewers.contains(ws), current)
                .await?;
        }
        Ok(())
    }

    /// Broadcasts a snapshot returned by
    /// [`commit_snapshot_event`](Self::commit_snapshot_event), unless a newer
    /// one or another worker connection has replaced it.
    ///
    /// # Errors
    /// As [`broadcast`](Self::broadcast).
    pub async fn broadcast_snapshot(
        &self,
        worker_id: &str,
        snapshot: &Event,
        worker: &WorkerConn,
    ) -> Result<(), HubError> {
        let seq = snapshot.get("event_seq");
        let is_current = |st: &WorkerTermState| is_current_snapshot(st, worker, seq);
        self.broadcast_while(worker_id, snapshot, |_| true, is_current)
            .await
    }

    pub(super) async fn broadcast_while(
        &self,
        worker_id: &str,
        msg: &Event,
        is_told: impl Fn(&BrowserConn) -> bool + Send + Sync,
        is_current: impl Fn(&WorkerTermState) -> bool + Send + Sync,
    ) -> Result<(), HubError> {
        let Some(browsers) = self.take_audience(worker_id, msg, &is_told, &is_current) else {
            return Ok(());
        };
        let gated = self.config().output_policy_gate.is_some() && is_content(kind(msg));
        let (shared, by_role) = if gated {
            let by_role = self.payloads_by_role(worker_id, msg, &browsers).await?;
            let state = self.registry.lock();
            if !state.workers.get(worker_id).is_some_and(&is_current) {
                return Ok(());
            }
            (String::new(), by_role)
        } else {
            (encode_browser_frame(msg), std::collections::HashMap::new())
        };
        let sends = browsers.iter().map(|(ws, role)| {
            let payload = if gated {
                by_role.get(role)
            } else {
                Some(&shared)
            };
            async move {
                match payload {
                    Some(payload) => send_to_browser(ws, payload).await,
                    None => Ok(()),
                }
            }
        });
        let dead: Vec<BrowserConn> = join_all(sends)
            .await
            .into_iter()
            .zip(&browsers)
            .filter(|(sent, _)| sent.is_err())
            .map(|(_, (ws, _))| ws.clone())
            .collect();
        self.forget_dead(worker_id, dead).await
    }

    /// Lets go of browsers that could not be sent to.
    pub(super) async fn forget_dead(
        &self,
        worker_id: &str,
        dead: Vec<BrowserConn>,
    ) -> Result<(), HubError> {
        if dead.is_empty() {
            return Ok(());
        }
        Self::log().debug(&format!(
            "broadcast_send_failed worker_id={worker_id} dead={}",
            dead.len()
        ));
        if self.remove_dead_browsers(worker_id, dead).await? {
            self.broadcast_hijack_state(worker_id).await;
        }
        Ok(())
    }

    /// The browsers of a worker that are not starting up any more.
    pub(super) fn live_browsers(&self, worker_id: &str) -> Vec<(BrowserConn, Role)> {
        let state = self.registry.lock();
        let Some(st) = state.workers.get(worker_id) else {
            return Vec::new();
        };
        let is_live = |ws: &BrowserConn| {
            let record = state.browsers.get(ws);
            record.is_none_or(|record| record.startup.is_none())
        };
        let live = st.browsers.iter().filter(|(ws, _)| is_live(ws));
        live.map(|(ws, role)| (ws.clone(), *role)).collect()
    }

    /// Who is to be sent `msg` now, or `None` when it is out of date. It is held
    /// for browsers that are still being greeted, unless it only says where a
    /// cursor is.
    fn take_audience(
        &self,
        worker_id: &str,
        msg: &Event,
        is_told: &impl Fn(&BrowserConn) -> bool,
        is_current: &impl Fn(&WorkerTermState) -> bool,
    ) -> Option<Vec<(BrowserConn, Role)>> {
        let is_held = kind(msg) != MSG_PRESENCE_UPDATE;
        let mut held = None;
        let mut state = self.registry.lock();
        let state = &mut *state;
        let st = state.workers.get(worker_id).filter(|st| is_current(st))?;
        let mut live = Vec::with_capacity(st.browsers.len());
        for (ws, role) in st.browsers.iter().filter(|(ws, _)| is_told(ws)) {
            match state.browsers.get_mut(ws).and_then(|r| r.startup.as_mut()) {
                None => live.push((ws.clone(), *role)),
                Some(backlog) if is_held => {
                    let (frame, characters) = held.get_or_insert_with(|| {
                        let characters = encode_browser_frame(msg).chars().count();
                        (Arc::new(msg.clone()), characters)
                    });
                    backlog.hold(frame, *characters);
                }
                Some(_) => {}
            }
        }
        Some(live)
    }

    /// The `hijack_state` frame for `ws`.
    #[must_use]
    pub fn hijack_state_msg_for(&self, worker_id: &str, ws: &BrowserConn) -> HijackStateFrame {
        let now = self.monotonic();
        let state = self.registry.lock();
        state.workers.get(worker_id).map_or_else(
            || make_hijack_state_frame(false, None, None, "hijack"),
            |st| hijack_state_for(self, st, ws, now),
        )
    }

    /// Sends every live browser its hijack state, returning the unreachable
    /// ones. Those still starting up are told when they have.
    async fn send_hijack_state(&self, worker_id: &str) -> Vec<BrowserConn> {
        let now = self.monotonic();
        let held = Event::from_iter([("type".to_owned(), HIJACK_STATE.into())]);
        let characters = encode_browser_frame(&held).chars().count();
        let held = Arc::new(held);
        let frames: Vec<(BrowserConn, String)> = {
            let mut state = self.registry.lock();
            let state = &mut *state;
            let Some(st) = state.workers.get(worker_id) else {
                return Vec::new();
            };
            for ws in st.browsers.keys() {
                let record = state.browsers.get_mut(ws);
                if let Some(backlog) = record.and_then(|record| record.startup.as_mut()) {
                    backlog.hold(&held, characters);
                }
            }
            state
                .live_browsers(worker_id)
                .into_iter()
                .map(|(ws, _)| {
                    let payload = encode_typed(&hijack_state_for(self, st, &ws, now));
                    (ws, payload)
                })
                .collect()
        };
        let sends = frames
            .iter()
            .map(|(ws, payload)| send_to_browser(ws, payload));
        let results = join_all(sends).await;
        results
            .into_iter()
            .zip(frames)
            .filter(|(sent, _)| sent.is_err())
            .map(|(_, (ws, _))| ws)
            .collect()
    }

    /// Tells every browser of `worker_id` who holds the session. When some turn
    /// out dead they are removed and the rest are told again, since a dead one
    /// may have been the owner.
    pub async fn broadcast_hijack_state(&self, worker_id: &str) {
        let dead = self.send_hijack_state(worker_id).await;
        if dead.is_empty() {
            return;
        }
        if let Err(error) = self.remove_dead_browsers(worker_id, dead).await {
            Self::log().debug(&format!(
                "remove_dead_browsers_failed worker_id={worker_id} error={error}"
            ));
        }
        self.send_hijack_state(worker_id).await;
    }

    /// Sends `msg` to the worker, `source` being the browser that typed it.
    /// Returns whether the worker is still there; a tunnel worker silently
    /// drops messages it has no use for.
    pub async fn send_worker(
        &self,
        worker_id: &str,
        msg: &Event,
        source: Option<&BrowserConn>,
    ) -> bool {
        if let (Some(source), "input") = (source, kind(msg)) {
            self.record_keystroke(source);
        }
        let target = {
            let state = self.registry.lock();
            state
                .workers
                .get(worker_id)
                .and_then(|st| Some((st.worker_ws.clone()?, st.is_tunnel_worker)))
        };
        match target {
            Some((worker, tunnel)) => {
                self.deliver(worker_id, &worker, tunnel, msg).await != WorkerSend::Failed
            }
            None => false,
        }
    }

    /// Sends `msg` over one particular worker connection and detaches it when
    /// that fails.
    pub(super) async fn deliver(
        &self,
        worker_id: &str,
        worker: &WorkerConn,
        is_tunnel: bool,
        msg: &Event,
    ) -> WorkerSend {
        let socket = worker.socket();
        let send = async {
            if !is_tunnel {
                return Some(socket.send_text(&encode_worker_frame(msg)).await);
            }
            let tunnel = socket.tunnel()?;
            match (kind(msg), msg.get("data")) {
                ("http_action" | "http_intercept_toggle" | "http_inspect_toggle", _) => {
                    Some(tunnel.send_http_control(msg).await)
                }
                ("input", Some(Value::String(data))) => Some(tunnel.send_input(data).await),
                _ => None,
            }
        };
        let error = match timeout(SEND_TIMEOUT, send).await {
            Ok(None) => return WorkerSend::Unsupported,
            Ok(Some(Ok(()))) => return WorkerSend::Sent,
            Ok(Some(Err(error))) => error.to_string(),
            Err(_) => "timed out".to_owned(),
        };
        Self::log().debug(&format!(
            "send_worker_failed worker_id={worker_id} error={error}"
        ));
        if let Some(st) = self.registry.lock().workers.get_mut(worker_id) {
            st.detach_worker(worker);
        }
        WorkerSend::Failed
    }
}
