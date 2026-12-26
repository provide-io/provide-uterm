// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The worker table and the lock that guards it (Go `hub/registry.go`).
//!
//! # Lock discipline
//!
//! One mutex guards every table of the hub: worker states, per-browser state,
//! resume-token latches and quota counts. It is only ever taken through
//! [`WorkerRegistry::lock`], which is private to the hub, for short
//! synchronous sections. No socket, gate, store or callback is called while it
//! is held, so nothing a caller supplies can re-enter it, and no `await`
//! happens under it. The only lock taken inside it is the approval store's,
//! which never takes this one.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tokio_util::sync::CancellationToken;

use super::errors::WorkerNotFound;
use super::eventbus::Event;
use super::ext::Role;
use super::models::WorkerTermState;
use super::reservation::Latch;
use super::socket::BrowserConn;
use crate::gui::GraphicalSession;

/// What the hub remembers about one browser besides its role.
#[derive(Debug, Default)]
pub(super) struct BrowserRecord {
    /// Token a reconnect can present.
    pub(super) resume_token: Option<String>,
    /// `Some` until the startup sequence ends: frames to deliver after it.
    pub(super) startup: Option<VecDeque<Arc<Event>>>,
    /// Revision of the approval request it waits for.
    pub(super) parked: Option<u64>,
    /// Input typed while parked.
    pub(super) hold: String,
    /// Input not yet ended by a newline.
    pub(super) line: String,
    /// The subject counted against the connection quota.
    pub(super) principal: Option<String>,
    /// Monotonic times of the latest input frames.
    pub(super) keystrokes: VecDeque<f64>,
}

impl BrowserRecord {
    /// Forgets everything but the resume token and the quota slot, which stay
    /// until the connection's own cleanup.
    pub(super) fn reset(&mut self) {
        *self = Self {
            resume_token: self.resume_token.take(),
            principal: self.principal.take(),
            ..Self::default()
        };
    }
}

/// Every table of the hub.
#[derive(Default)]
pub(super) struct HubState {
    pub(super) workers: HashMap<String, WorkerTermState>,
    pub(super) browsers: HashMap<BrowserConn, BrowserRecord>,
    /// Released once the socket a token is bound to has finished
    /// disconnecting.
    pub(super) token_latches: HashMap<String, Latch>,
    pub(super) principal_counts: HashMap<String, usize>,
    /// The sessions whose end somebody waits for.
    ends: HashMap<String, Weak<CancellationToken>>,
}

/// The end of a session, from [`WorkerRegistry::session_end`].
#[derive(Debug, Clone)]
pub struct SessionEnd(Arc<CancellationToken>);

impl SessionEnd {
    /// Resolves once the session was deleted.
    pub async fn ended(&self) {
        self.0.cancelled().await;
    }

    /// Whether the session was deleted.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.0.is_cancelled()
    }
}

impl HubState {
    pub(super) fn record(&mut self, ws: &BrowserConn) -> &mut BrowserRecord {
        self.browsers.entry(ws.clone()).or_default()
    }

    /// Browsers of `worker_id` past their startup window.
    pub(super) fn live_browsers(&self, worker_id: &str) -> Vec<(BrowserConn, Role)> {
        let Some(st) = self.workers.get(worker_id) else {
            return Vec::new();
        };
        st.browsers
            .iter()
            .filter(|(ws, _)| self.browsers.get(ws).is_none_or(|r| r.startup.is_none()))
            .map(|(ws, role)| (ws.clone(), *role))
            .collect()
    }

    /// Makes `token` the one bound to `ws`, returning the one it replaces.
    pub(super) fn bind_token(&mut self, ws: &BrowserConn, token: &str) -> Option<String> {
        self.token_latches.entry(token.to_owned()).or_default();
        let previous = self.record(ws).resume_token.replace(token.to_owned());
        let replaced = previous.filter(|p| p != token);
        if let Some(previous) = &replaced {
            self.release_token(previous);
        }
        replaced
    }

    pub(super) fn release_token(&mut self, token: &str) {
        if let Some(latch) = self.token_latches.remove(token) {
            latch.release();
        }
    }

    pub(super) fn release_quota(&mut self, subject: &str) {
        if let Some(count) = self.principal_counts.get_mut(subject) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.principal_counts.remove(subject);
            }
        }
    }
}

/// The workers the hub knows, by id.
///
/// States are handed out as copies: changing one changes nothing until it is
/// [`put`](Self::put) back, and the hub's own operations are the way to
/// change a live one.
#[derive(Default)]
pub struct WorkerRegistry {
    state: Mutex<HubState>,
}

impl std::fmt::Debug for WorkerRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerRegistry").finish_non_exhaustive()
    }
}

/// Closes a removed worker's console, outside the lock.
fn close_console(state: Option<WorkerTermState>) -> Option<WorkerTermState> {
    if let Some(console) = state.as_ref().and_then(|st| st.graphical_session.as_ref()) {
        let _ = console.close();
    }
    state
}

impl WorkerRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// See the module documentation. A panic under the lock leaves the tables
    /// valid, so poisoning is ignored.
    pub(super) fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy of the state of `worker_id`.
    #[must_use]
    pub fn get(&self, worker_id: &str) -> Option<WorkerTermState> {
        self.lock().workers.get(worker_id).cloned()
    }

    /// As [`get`](Self::get), for a worker that must exist.
    ///
    /// # Errors
    /// [`WorkerNotFound`] when it does not.
    pub fn require(&self, worker_id: &str) -> Result<WorkerTermState, WorkerNotFound> {
        self.get(worker_id)
            .ok_or_else(|| WorkerNotFound(worker_id.to_owned()))
    }

    /// Inserts or replaces a state.
    pub fn put(&self, worker_id: &str, state: WorkerTermState) {
        self.lock().workers.insert(worker_id.to_owned(), state);
    }

    /// Inserts `state` unless the worker exists, returning a copy of what is
    /// there now.
    pub fn set_default(&self, worker_id: &str, state: WorkerTermState) -> WorkerTermState {
        self.lock()
            .workers
            .entry(worker_id.to_owned())
            .or_insert(state)
            .clone()
    }

    /// Removes a worker, closing its console.
    pub fn pop(&self, worker_id: &str) -> Option<WorkerTermState> {
        let removed = self.lock().workers.remove(worker_id);
        close_console(removed)
    }

    /// As [`pop`](Self::pop), reporting only whether it existed.
    pub fn discard(&self, worker_id: &str) -> bool {
        self.pop(worker_id).is_some()
    }

    /// Tells of the end of the session of `worker_id`, if that comes while
    /// somebody holds what this returns.
    #[must_use]
    pub fn session_end(&self, worker_id: &str) -> SessionEnd {
        let ends = &mut self.lock().ends;
        if let Some(end) = ends.get(worker_id).and_then(Weak::upgrade) {
            return SessionEnd(end);
        }
        ends.retain(|_, end| end.strong_count() > 0);
        let end = Arc::new(CancellationToken::new());
        ends.insert(worker_id.to_owned(), Arc::downgrade(&end));
        SessionEnd(end)
    }

    /// Closes the graphical consoles of a session that is no more.
    ///
    /// The state stays for as long as somebody is at the terminal, and the next
    /// session under the id takes it over; the console it must not take over.
    pub fn end_session(&self, worker_id: &str) {
        let console = {
            let mut state = self.lock();
            if let Some(end) = state.ends.remove(worker_id).and_then(|end| end.upgrade()) {
                end.cancel();
            }
            let worker = state.workers.get_mut(worker_id);
            worker.and_then(|st| st.graphical_session.take())
        };
        if let Some(console) = console {
            let _ = console.close();
        }
    }

    /// Removes a worker nothing refers to any more.
    pub(super) fn pop_if_idle(&self, worker_id: &str) -> bool {
        let removed = {
            let mut state = self.lock();
            let idle = state.workers.get(worker_id).is_some_and(|st| {
                st.worker_ws.is_none() && st.browsers.is_empty() && st.lease().is_idle()
            });
            if idle {
                state.workers.remove(worker_id)
            } else {
                None
            }
        };
        close_console(removed).is_some()
    }

    /// Whether the worker is registered.
    #[must_use]
    pub fn contains(&self, worker_id: &str) -> bool {
        self.lock().workers.contains_key(worker_id)
    }

    /// Copies of every state, in no particular order.
    #[must_use]
    pub fn all(&self) -> Vec<WorkerTermState> {
        self.lock().workers.values().cloned().collect()
    }

    /// Every worker id, sorted.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.lock().workers.keys().cloned().collect();
        keys.sort_unstable();
        keys
    }

    /// Number of workers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().workers.len()
    }

    /// Whether there are no workers.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The console of `worker_id`.
    #[must_use]
    pub fn graphical_session(&self, worker_id: &str) -> Option<Arc<dyn GraphicalSession>> {
        self.lock()
            .workers
            .get(worker_id)
            .and_then(|st| st.graphical_session.clone())
    }

    /// Attaches a console to an existing worker, returning the one it
    /// replaces. Removing the worker closes it, and so does the end of its
    /// session: `end` is from before the console was dialled.
    ///
    /// # Errors
    /// [`WorkerNotFound`] when the worker does not exist, or its session has
    /// ended.
    pub fn attach_console(
        &self,
        worker_id: &str,
        console: Arc<dyn GraphicalSession>,
        end: &SessionEnd,
    ) -> Result<Option<Arc<dyn GraphicalSession>>, WorkerNotFound> {
        self.lock()
            .workers
            .get_mut(worker_id)
            // Under the lock, as a session is ended.
            .filter(|_| !end.has_ended())
            .map(|st| st.graphical_session.replace(console))
            .ok_or_else(|| WorkerNotFound(worker_id.to_owned()))
    }
}
