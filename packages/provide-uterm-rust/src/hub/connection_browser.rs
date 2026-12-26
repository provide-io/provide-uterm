// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser connections (Go `hub/connection_browser.go`,
//! `hub/close_browsers.go`).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use serde_json::{json, Value};
use tokio::time::timeout;

use super::encode::{encode_browser_frame, encode_typed, kind, object};
use super::errors::{HubError, PolicyGateError, ResumeStoreError, WebSocketRejection};
use super::eventbus::Event;
use super::ext::{PrincipalRef, Role};
use super::models::WorkerTermState;
use super::registry::WorkerRegistry;
use super::reservation::{Deadline, SlotKind, Step};
use super::router_broadcast::send_to_browser;
use super::router_redaction::{is_content, redact_frame_fields};
use super::socket::{BrowserConn, SocketError};
use super::termhub::TermHub;
use super::waiting::{Backlog, HIJACK_STATE, TOO_SLOW, TOO_SLOW_REASON};
use crate::bridge::InputMode;
use crate::people::identity_in;

/// Longest wait for a socket to close, and for a token to become ready.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// RFC 6455's status for a server that cannot go on.
const CLOSE_INTERNAL_ERROR: u16 = 1011;

/// A worker as one browser sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserStateSnapshot {
    /// Whether anyone holds the session.
    pub is_hijacked: bool,
    /// Whether this browser does.
    pub hijacked_by_me: bool,
    /// Whether a worker is connected.
    pub worker_online: bool,
    /// Who may type.
    pub input_mode: InputMode,
}

/// What a browser is told when it connects.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserRegistration {
    /// The state of the session.
    pub state: BrowserStateSnapshot,
    /// The newest screen, redacted for this browser.
    pub initial_snapshot: Option<Event>,
    /// Token to resume with after a reconnect.
    pub resume_token: Option<String>,
}

/// What a browser's disconnect did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BrowserDisconnect {
    /// Whether it held the session.
    pub was_owner: bool,
    /// Whether a REST client holds the session now.
    pub rest_still_active: bool,
    /// Whether its lease had vanished without the worker being resumed.
    pub resume_without_owner: bool,
    /// Whether the worker was told to run on.
    pub resume_sent: bool,
}

fn view(st: &WorkerTermState, ws: &BrowserConn, now: f64) -> BrowserStateSnapshot {
    BrowserStateSnapshot {
        is_hijacked: st.is_hijacked(now),
        hijacked_by_me: st.is_dashboard_owner(ws, now),
        worker_online: st.worker_ws.is_some(),
        input_mode: st.input_mode,
    }
}

/// Whether the worker still needs resuming although no lease is left. It does
/// not when the newest hijack event is an expiry, which resumed it.
fn scan_events_for_resume(events: &VecDeque<Arc<Event>>) -> bool {
    events
        .iter()
        .rev()
        .find_map(|event| match kind(event) {
            "hijack_owner_expired" | "hijack_lease_expired" => Some(false),
            "hijack_acquired" | "hijack_released" => Some(true),
            _ => None,
        })
        .unwrap_or(true)
}

/// Why a browser was not told what was held for it.
#[derive(Debug, thiserror::Error)]
enum Untold {
    #[error("too much was held for it")]
    TooMuch,
    #[error(transparent)]
    Policy(#[from] PolicyGateError),
    #[error(transparent)]
    Gone(#[from] SocketError),
}

/// The person whose connections are counted. Anonymous connections are not.
fn quota_subject(ws: &BrowserConn) -> Option<String> {
    match ws.socket().principal() {
        Some(PrincipalRef::Principal(p))
            if !p.subject_id.is_empty() && p.subject_id != "anonymous" =>
        {
            Some(identity_in(p.tenant_id.as_deref(), &p.subject_id))
        }
        _ => None,
    }
}

/// Takes a registration back unless it is confirmed, also when the task
/// registering is dropped.
struct Rollback<'a> {
    registry: &'a WorkerRegistry,
    worker_id: &'a str,
    ws: &'a BrowserConn,
    confirmed: bool,
}

impl Drop for Rollback<'_> {
    fn drop(&mut self) {
        if self.confirmed {
            return;
        }
        {
            let mut state = self.registry.lock();
            if let Some(st) = state.workers.get_mut(self.worker_id) {
                st.browsers.remove(self.ws);
            }
            if let Some(record) = state.browsers.remove(self.ws) {
                if let Some(subject) = record.principal {
                    state.release_quota(&subject);
                }
                if let Some(token) = record.resume_token {
                    state.release_token(&token);
                }
            }
        }
        self.registry.pop_if_idle(self.worker_id);
    }
}

impl TermHub {
    /// Adds `ws` to the browsers of `worker_id`. With `defer_broadcast` it is
    /// sent nothing until
    /// [`activate_browser_broadcasts`](Self::activate_browser_broadcasts).
    ///
    /// The worker need not exist yet. Register a socket once. Follow a success with
    /// [`cleanup_browser_disconnect`](Self::cleanup_browser_disconnect), an
    /// error with nothing: it leaves no trace.
    ///
    /// # Errors
    /// [`HubError::Rejected`] when the subject has too many connections;
    /// otherwise when the resume store or the output policy fails.
    pub async fn register_browser(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        role: Role,
        defer_broadcast: bool,
    ) -> Result<BrowserRegistration, HubError> {
        self.take_quota(ws)?;
        let mut rollback = Rollback {
            registry: &self.registry,
            worker_id,
            ws,
            confirmed: false,
        };
        let resume_token = match self.resume_store() {
            Some(store) => {
                let ttl_s = self.config().resume_ttl_s;
                let holder = ws.socket().holder();
                let token = store.create(worker_id, role, ttl_s, holder.as_deref());
                Some(token.await?)
            }
            None => None,
        };
        let now = self.monotonic();
        let (state, snapshot) = {
            let mut state = self.registry.lock();
            if let Some(token) = &resume_token {
                state.bind_token(ws, token);
            }
            if defer_broadcast {
                state
                    .record(ws)
                    .startup
                    .get_or_insert_with(Backlog::default);
            }
            let st = state
                .workers
                .entry(worker_id.to_owned())
                .or_insert_with(|| WorkerTermState::new(now));
            st.browsers.insert(ws.clone(), role);
            (view(st, ws, now), st.last_snapshot.clone())
        };
        let initial_snapshot = match snapshot {
            Some(snapshot) => Some(
                self.redact_snapshot_for_recipient(worker_id, &snapshot, ws)
                    .await?,
            ),
            None => None,
        };
        rollback.confirmed = true;
        Self::log().info(&format!(
            "session.registered worker_id={worker_id} session_type=browser role={}",
            role.as_str()
        ));
        self.emit_telemetry(
            "session.registered",
            worker_id,
            None,
            Some(role),
            object(json!({"session_type": "browser"})),
        )
        .await;
        Ok(BrowserRegistration {
            state,
            initial_snapshot,
            resume_token,
        })
    }

    fn take_quota(&self, ws: &BrowserConn) -> Result<(), WebSocketRejection> {
        let subject = quota_subject(ws);
        let max = self.config().max_connections_per_principal;
        let mut state = self.registry.lock();
        let state = &mut *state;
        let Some(subject) = subject else {
            state.record(ws);
            return Ok(());
        };
        if state.record(ws).principal.is_some() {
            return Ok(());
        }
        let count = state.principal_counts.entry(subject.clone()).or_default();
        if *count >= max {
            state.browsers.remove(ws);
            return Err(WebSocketRejection::policy("too many connections"));
        }
        *count += 1;
        state.record(ws).principal = Some(subject);
        Ok(())
    }

    /// The state of the session as `ws` sees it.
    #[must_use]
    pub fn register_browser_state_snapshot(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
    ) -> BrowserStateSnapshot {
        self.with_worker(worker_id, |st, now| view(st, ws, now))
            .unwrap_or(BrowserStateSnapshot {
                is_hijacked: false,
                hijacked_by_me: false,
                worker_online: false,
                input_mode: InputMode::Hijack,
            })
    }

    /// Tells `ws` what was held for it while it was greeted, and lets it hear
    /// the broadcasts from there on. It is held for until nothing is any more,
    /// so that a frame that is broadcast meanwhile takes its place behind the
    /// others.
    ///
    /// One for which too much is held is closed, and so is one of which the
    /// output policy cannot say what it may read.
    pub async fn activate_browser_broadcasts(&self, worker_id: &str, ws: &BrowserConn) {
        while let Some(backlog) = self.take_backlog(worker_id, ws) {
            let Err(untold) = self.tell_backlog(worker_id, ws, backlog).await else {
                continue;
            };
            Self::log().warn(&format!(
                "startup_backlog_not_told worker_id={worker_id} error={untold}"
            ));
            // It is held for from here on too, so that no broadcast is sent to
            // it; its disconnect clears that.
            if let Some(record) = self.registry.lock().browsers.get_mut(ws) {
                record.startup = Some(Backlog::default());
            }
            match untold {
                Untold::TooMuch => self.close_browser(ws, TOO_SLOW, TOO_SLOW_REASON).await,
                Untold::Policy(_) => {
                    self.close_browser(ws, CLOSE_INTERNAL_ERROR, "output policy failed")
                        .await;
                }
                Untold::Gone(_) => {}
            }
            return;
        }
    }

    /// What is held for `ws`. When there is nothing it is held for no more, in
    /// the same step.
    fn take_backlog(&self, worker_id: &str, ws: &BrowserConn) -> Option<Backlog> {
        let mut state = self.registry.lock();
        let is_registered = state
            .workers
            .get(worker_id)
            .is_some_and(|st| st.browsers.contains_key(ws));
        let record = state.browsers.get_mut(ws)?;
        let backlog = std::mem::take(record.startup.as_mut()?);
        if !backlog.is_empty() {
            return Some(backlog);
        }
        if is_registered {
            record.startup = None;
        }
        None
    }

    /// Sends a backlog as `ws` may see it now. The policy is asked once.
    async fn tell_backlog(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        mut backlog: Backlog,
    ) -> Result<(), Untold> {
        if backlog.too_much {
            return Err(Untold::TooMuch);
        }
        let has_missed = backlog.waiting.missed;
        let screen = if has_missed {
            self.get_last_snapshot(worker_id, None).await?
        } else {
            None
        };
        let screen = screen.map(|mut screen| {
            screen.insert("type".to_owned(), "snapshot".into());
            Arc::new(screen)
        });
        let held = std::iter::from_fn(|| backlog.waiting.take());
        let frames: Vec<Arc<Event>> = screen.into_iter().chain(held).collect();
        let redactor = if frames.iter().any(|frame| is_content(kind(frame))) {
            self.redactor_for(worker_id, ws).await?
        } else {
            None
        };
        for frame in frames {
            let payload = match &redactor {
                _ if kind(&frame) == HIJACK_STATE => {
                    encode_typed(&self.hijack_state_msg_for(worker_id, ws))
                }
                Some(redactor) => encode_browser_frame(&redact_frame_fields(&frame, redactor)),
                None => encode_browser_frame(&frame),
            };
            send_to_browser(ws, &payload).await?;
        }
        if has_missed {
            self.request_screen_for(worker_id, ws).await;
        }
        Ok(())
    }

    /// Cleans up after `ws` disconnected. `owned_hijack` says whether its route
    /// last knew it to hold the session. If that leaves the session free the
    /// worker is resumed. Afterwards the browser's resume token is ready for
    /// use, noting whether it held the session.
    ///
    /// # Errors
    /// [`HubError::Timeout`] when another transition took too long.
    pub async fn cleanup_browser_disconnect(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        owned_hijack: bool,
    ) -> Result<BrowserDisconnect, HubError> {
        let (hub, id, ws) = (self.clone(), worker_id.to_owned(), ws.clone());
        self.shielded(async move { hub.forget_browser(&id, &ws, owned_hijack).await })
            .await?
    }

    async fn forget_browser(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        owned_hijack: bool,
    ) -> Result<BrowserDisconnect, HubError> {
        let left = self
            .transition(worker_id, Deadline::operation(), |state, now| {
                let mut out = BrowserDisconnect::default();
                let Some(st) = state.workers.get_mut(worker_id) else {
                    return Step::Done((out, false));
                };
                if let Some(slot) = &st.slot {
                    return Step::Wait(slot.latch.clone());
                }
                st.awaiting_screen.remove(ws);
                let registered = st.browsers.remove(ws).is_some();
                out.was_owner = st.is_dashboard_owner(ws, now);
                if out.was_owner {
                    st.clear_owner();
                    out.rest_still_active = st.has_valid_rest_lease(now);
                } else if owned_hijack
                    && registered
                    && st.worker_ws.is_some()
                    && !st.is_hijacked(now)
                {
                    out.resume_without_owner = scan_events_for_resume(&st.events);
                }
                let was_last = registered && st.browsers.is_empty();
                if (out.was_owner && !out.rest_still_active) || out.resume_without_owner {
                    Step::Hold(SlotKind::Resume, (out, was_last))
                } else {
                    Step::Done((out, was_last))
                }
            })
            .await;
        // Whatever happened above, the socket is gone.
        let was_owner = matches!(&left, Ok(((out, _), _)) if out.was_owner);
        self.release_browser_record(ws, was_owner || owned_hijack)
            .await;
        let ((mut out, was_last), reservation) = match left {
            Ok(left) => left,
            Err(error) => {
                self.with_worker(worker_id, |st, now| {
                    st.awaiting_screen.remove(ws);
                    st.browsers.remove(ws);
                    if st.is_dashboard_owner(ws, now) {
                        st.clear_owner();
                    }
                });
                return Err(error);
            }
        };
        if reservation.is_some() {
            out.resume_sent = self
                .resume_reserved(worker_id, "dashboard", self.wall())
                .await;
            if out.resume_sent {
                self.notify_hijack_changed(worker_id, false, None);
            }
        }
        drop(reservation);
        if was_last {
            if let Some(on_empty) = &self.config().on_worker_empty {
                self.spawn_background(on_empty(worker_id.to_owned()));
            }
        }
        Self::log().info(&format!(
            "session.disconnected worker_id={worker_id} session_type=browser"
        ));
        self.emit_telemetry(
            "session.disconnected",
            worker_id,
            None,
            None,
            object(json!({"session_type": "browser"})),
        )
        .await;
        Ok(out)
    }

    /// Drops the record of `ws`. Its token is released only once the store has
    /// noted the ownership, so a browser waiting for it reads the truth.
    async fn release_browser_record(&self, ws: &BrowserConn, was_owner: bool) {
        let token = {
            let mut state = self.registry.lock();
            let record = state.browsers.remove(ws);
            let (principal, token) = record.map_or((None, None), |r| (r.principal, r.resume_token));
            if let Some(subject) = principal {
                state.release_quota(&subject);
            }
            token
        };
        let Some(token) = token else {
            return;
        };
        if let (true, Some(store)) = (was_owner, self.resume_store()) {
            let marked = Deadline::operation()
                .run(store.mark_hijack_owner(&token, true))
                .await;
            if !matches!(marked, Ok(Ok(()))) {
                Self::log().warn("resume_token_mark_owner_failed");
            }
        }
        self.registry.lock().release_token(&token);
    }

    /// Waits up to five seconds until the browser `token` belonged to has been
    /// cleaned up, so that its session says whether it held the lease. Returns
    /// at once for a token bound to `ws` itself or to nobody, and `false` when
    /// the time ran out.
    pub async fn wait_resume_token_ready(&self, token: &str, ws: Option<&BrowserConn>) -> bool {
        let latch = {
            let state = self.registry.lock();
            let own = ws
                .and_then(|ws| state.browsers.get(ws))
                .and_then(|r| r.resume_token.as_deref());
            if own == Some(token) {
                None
            } else {
                state.token_latches.get(token).cloned()
            }
        };
        match latch {
            Some(latch) => timeout(CLOSE_TIMEOUT, latch.wait()).await.is_ok(),
            None => true,
        }
    }

    /// Binds a new resume token to `ws` and revokes the one it had.
    ///
    /// # Errors
    /// When the store fails to revoke the old token.
    pub async fn replace_browser_resume_token(
        &self,
        ws: &BrowserConn,
        token: &str,
    ) -> Result<(), ResumeStoreError> {
        let replaced = {
            let mut state = self.registry.lock();
            if !state.browsers.contains_key(ws) {
                return Ok(());
            }
            state.bind_token(ws, token)
        };
        match (replaced, self.resume_store()) {
            (Some(old), Some(store)) => store.revoke(&old).await,
            _ => Ok(()),
        }
    }

    /// Changes the role of a connected browser.
    pub fn set_browser_role(&self, worker_id: &str, ws: &BrowserConn, role: Role) {
        self.with_worker(worker_id, |st, _| {
            if let Some(current) = st.browsers.get_mut(ws) {
                *current = role;
            }
        });
    }

    /// The role of a connected browser.
    #[must_use]
    pub fn get_worker_browser_role(&self, worker_id: &str, ws: &BrowserConn) -> Option<Role> {
        self.with_worker(worker_id, |st, _| st.browsers.get(ws).copied())?
    }

    /// Browsers connected to `worker_id`.
    #[must_use]
    pub fn browser_count(&self, worker_id: &str) -> usize {
        self.with_worker(worker_id, |st, _| st.browsers.len())
            .unwrap_or(0)
    }

    /// Browsers connected to any worker.
    #[must_use]
    pub fn browser_count_total(&self) -> usize {
        let state = self.registry.lock();
        state.workers.values().map(|st| st.browsers.len()).sum()
    }

    pub(super) async fn close_browser(&self, ws: &BrowserConn, code: u16, reason: &str) {
        // A socket that is closing already has nothing left to be told.
        let _ = timeout(CLOSE_TIMEOUT, ws.socket().close(code, reason)).await;
    }

    /// Closes the browsers of `worker_id` that `matches` selects, returning how
    /// many. Their routes then clean up.
    pub async fn close_browsers_where(
        &self,
        worker_id: &str,
        matches: impl Fn(&BrowserConn, Role) -> bool + Send,
        code: u16,
        reason: &str,
    ) -> usize {
        let browsers = self
            .with_worker(worker_id, |st, _| st.browsers.clone())
            .unwrap_or_default();
        let selected: Vec<BrowserConn> = browsers
            .into_iter()
            .filter(|(ws, role)| matches(ws, *role))
            .map(|(ws, _)| ws)
            .collect();
        join_all(
            selected
                .iter()
                .map(|ws| self.close_browser(ws, code, reason)),
        )
        .await;
        selected.len()
    }

    /// Asks the worker for a snapshot. Returns whether a worker is connected.
    pub async fn request_snapshot(&self, worker_id: &str) -> bool {
        self.request(worker_id, "snapshot_req").await
    }

    /// Asks the worker for an analysis. Returns whether a worker is connected.
    pub async fn request_analysis(&self, worker_id: &str) -> bool {
        self.request(worker_id, "analyze_req").await
    }

    async fn request(&self, worker_id: &str, frame_type: &str) -> bool {
        let mut msg = Event::new();
        msg.insert("type".to_owned(), Value::from(frame_type));
        msg.insert("req_id".to_owned(), Value::from(self.new_id()));
        msg.insert("ts".to_owned(), Value::from(self.wall()));
        self.send_worker(worker_id, &msg, None).await
    }
}
