// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Per-worker state (Go `hub/models.go`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use subtle::ConstantTimeEq as _;

use super::errors::InvalidInputModeError;
use super::eventbus::Event;
use super::ext::Role;
use super::reservation::Slot;
use super::rest_input::RestInput;
use super::socket::{BrowserConn, WorkerConn};
use crate::bridge::InputMode;
use crate::gui::GraphicalSession;

/// Reads the wire spelling of an input mode.
///
/// # Errors
/// [`InvalidInputModeError`] for anything but `hijack` and `open`.
pub fn parse_input_mode(mode: &str) -> Result<InputMode, InvalidInputModeError> {
    match mode {
        "hijack" => Ok(InputMode::Hijack),
        "open" => Ok(InputMode::Open),
        _ => Err(InvalidInputModeError(mode.to_owned())),
    }
}

/// A REST hijack lease. Times are the hub clock's monotonic seconds.
#[derive(Clone, PartialEq)]
pub struct HijackSession {
    /// The secret that proves the lease.
    pub hijack_id: String,
    /// Self-declared label of the holder.
    pub owner: String,
    /// When the lease lapses.
    pub lease_expires_at: f64,
    /// When it was acquired.
    pub acquired_at: f64,
    /// When it was last extended.
    pub last_heartbeat: f64,
    /// Authenticated subject that acquired it, unlike `owner`.
    pub acquired_by: Option<String>,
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
    /// Whether `hijack_id` proves this lease, compared in constant time.
    #[must_use]
    pub fn is_held_by(&self, hijack_id: &str) -> bool {
        self.hijack_id.as_bytes().ct_eq(hijack_id.as_bytes()).into()
    }

    /// Whether the lease runs past `now`.
    #[must_use]
    pub fn is_live(&self, now: f64) -> bool {
        self.lease_expires_at > now
    }
}

/// The two lease slots of a worker, taken together: a dashboard browser's and
/// a REST client's.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HijackLease {
    /// The browser holding the dashboard lease.
    pub ws: Option<BrowserConn>,
    /// When it lapses.
    pub ws_expires_at: Option<f64>,
    /// The REST lease.
    pub session: Option<HijackSession>,
}

impl HijackLease {
    /// Whether both slots are empty.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.ws.is_none() && self.session.is_none()
    }

    /// Whether the dashboard slot is held past `now`. A slot without an expiry
    /// is not active here, unlike in
    /// [`WorkerTermState::is_dashboard_hijack_active`].
    #[must_use]
    pub fn is_dashboard_active(&self, now: f64) -> bool {
        self.ws.is_some() && self.ws_expires_at.is_some_and(|at| at > now)
    }

    /// Whether the REST slot is held past `now`.
    #[must_use]
    pub fn is_rest_active(&self, now: f64) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_live(now))
    }

    /// Whether either slot is held past `now`.
    #[must_use]
    pub fn is_active(&self, now: f64) -> bool {
        self.is_dashboard_active(now) || self.is_rest_active(now)
    }

    /// Empties the slots that lapsed by `now`, returning
    /// `(rest_expired, dashboard_expired)`. An empty slot does not expire.
    pub fn expire(&mut self, now: f64) -> (bool, bool) {
        let rest = self.session.as_ref().is_some_and(|s| !s.is_live(now));
        let dashboard = self.ws.is_some() && self.ws_expires_at.is_some_and(|at| at <= now);
        if rest {
            self.session = None;
        }
        if dashboard {
            self.ws = None;
            self.ws_expires_at = None;
        }
        (rest, dashboard)
    }
}

/// A value no worker state has carried before, so a decision made about one
/// state can never match another, even a new state under the same id.
fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The place of a worker's connection in the order in which they arrive.
///
/// Take it before answering the upgrade. The answer may take longer than the
/// worker waits; it comes back then, and the connection it gave up is
/// registered after the one it came back with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Arrival(u64);

impl Arrival {
    /// The next place.
    #[must_use]
    pub fn now() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Everything the hub knows about one worker.
///
/// The live state is only touched under the hub's lock; what the registry
/// hands out is a copy.
#[derive(Clone)]
pub struct WorkerTermState {
    /// The connected worker.
    pub worker_ws: Option<WorkerConn>,
    /// When it arrived.
    pub worker_arrival: Arrival,
    /// Connected browsers and their roles.
    pub browsers: HashMap<BrowserConn, Role>,
    /// The browser holding the dashboard lease.
    pub hijack_owner: Option<BrowserConn>,
    /// When it lapses; `None` with an owner is a hold without end.
    pub hijack_owner_expires_at: Option<f64>,
    /// The REST lease.
    pub hijack_session: Option<HijackSession>,
    /// Changes with every change of owner or worker, fencing work authorised
    /// before it.
    pub ownership_generation: u64,
    /// Who may type.
    pub input_mode: InputMode,
    /// Whether an authenticated caller chose the mode. A `worker_hello` may
    /// not lower a chosen `hijack` to `open`.
    pub input_mode_set_by_operator: bool,
    /// Whether the current socket's `worker_hello` was processed, so that
    /// `input_mode` is no longer just the default.
    pub hello_applied: bool,
    /// Browsers waiting for the current worker's screen.
    pub(super) awaiting_screen: HashSet<BrowserConn>,
    pub(super) screen_asked_at: Option<f64>,
    pub(super) screen_timer: Option<tokio_util::sync::CancellationToken>,
    pub(super) turns: super::turns::Turns,
    /// The newest screen, unredacted.
    pub last_snapshot: Option<Arc<Event>>,
    /// Recent events, redacted, oldest first.
    pub events: VecDeque<Arc<Event>>,
    /// Sequence number of the newest event.
    pub event_seq: u64,
    /// Sequence number of the oldest event still in the ring.
    pub min_event_seq: u64,
    /// Monotonic time of the last activity.
    pub last_activity_at: f64,
    /// Protocol version from the hello.
    pub protocol_version: Option<i64>,
    /// Whether the worker speaks the binary tunnel protocol.
    pub is_tunnel_worker: bool,
    /// The graphical console attached to the session.
    pub graphical_session: Option<Arc<dyn GraphicalSession>>,
    /// What the REST lease has typed and is not delivered yet.
    pub(super) rest_input: RestInput,
    /// Held while a transition does I/O outside the lock.
    pub(super) slot: Option<Slot>,
}

impl fmt::Debug for WorkerTermState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerTermState")
            .field("worker_ws", &self.worker_ws)
            .field("browsers", &self.browsers)
            .field("hijack_owner", &self.hijack_owner)
            .field("hijack_session", &self.hijack_session)
            .field("input_mode", &self.input_mode)
            .field("event_seq", &self.event_seq)
            .finish_non_exhaustive()
    }
}

impl WorkerTermState {
    /// A state with nothing connected, in hijack mode, last active at `now`.
    #[must_use]
    pub fn new(now: f64) -> Self {
        Self {
            worker_ws: None,
            worker_arrival: Arrival::default(),
            browsers: HashMap::new(),
            hijack_owner: None,
            hijack_owner_expires_at: None,
            hijack_session: None,
            ownership_generation: next_generation(),
            input_mode: InputMode::Hijack,
            input_mode_set_by_operator: false,
            hello_applied: false,
            turns: super::turns::Turns::default(),
            awaiting_screen: HashSet::new(),
            screen_asked_at: None,
            screen_timer: None,
            last_snapshot: None,
            events: VecDeque::new(),
            event_seq: 0,
            min_event_seq: 0,
            last_activity_at: now,
            protocol_version: None,
            is_tunnel_worker: false,
            graphical_session: None,
            rest_input: RestInput::default(),
            slot: None,
        }
    }

    /// A copy of the lease slots.
    #[must_use]
    pub fn lease(&self) -> HijackLease {
        HijackLease {
            ws: self.hijack_owner.clone(),
            ws_expires_at: self.hijack_owner_expires_at,
            session: self.hijack_session.clone(),
        }
    }

    /// Writes the lease slots back.
    pub fn apply_lease(&mut self, lease: HijackLease) {
        self.hijack_owner = lease.ws;
        self.hijack_owner_expires_at = lease.ws_expires_at;
        self.hijack_session = lease.session;
        self.bump_generation();
    }

    /// Whether a REST lease runs past `now`.
    #[must_use]
    pub fn has_valid_rest_lease(&self, now: f64) -> bool {
        self.hijack_session.as_ref().is_some_and(|s| s.is_live(now))
    }

    /// Whether a browser holds the session at `now`. An owner without an expiry
    /// holds it for good.
    #[must_use]
    pub fn is_dashboard_hijack_active(&self, now: f64) -> bool {
        self.hijack_owner.is_some() && self.hijack_owner_expires_at.is_none_or(|at| at > now)
    }

    /// Whether `ws` holds the session at `now`.
    #[must_use]
    pub fn is_dashboard_owner(&self, ws: &BrowserConn, now: f64) -> bool {
        self.hijack_owner.as_ref() == Some(ws) && self.is_dashboard_hijack_active(now)
    }

    /// Whether anyone holds the session at `now`.
    #[must_use]
    pub fn is_hijacked(&self, now: f64) -> bool {
        self.is_dashboard_hijack_active(now) || self.has_valid_rest_lease(now)
    }

    /// Whether `ws` may type at `now`: in open mode operators and admins, in
    /// hijack mode the dashboard owner alone.
    #[must_use]
    pub fn can_send_input(&self, ws: &BrowserConn, now: f64) -> bool {
        match self.input_mode {
            InputMode::Open => self.browsers.get(ws).is_some_and(|role| role.can_type()),
            InputMode::Hijack => self.is_dashboard_owner(ws, now),
        }
    }

    pub(super) fn bump_generation(&mut self) {
        self.ownership_generation = next_generation();
    }

    pub(super) fn set_owner(&mut self, ws: &BrowserConn, expires_at: f64) {
        self.hijack_owner = Some(ws.clone());
        self.hijack_owner_expires_at = Some(expires_at);
        self.bump_generation();
    }

    pub(super) fn clear_owner(&mut self) {
        self.hijack_owner = None;
        self.hijack_owner_expires_at = None;
        self.bump_generation();
    }

    pub(super) fn cancel_screen_timer(&mut self) {
        if let Some(timer) = self.screen_timer.take() {
            timer.cancel();
        }
    }

    pub(super) fn stop_waiting(&mut self, ws: &BrowserConn) {
        self.turns.leave(ws);
        if self.awaiting_screen.remove(ws)
            && self.awaiting_screen.is_empty()
            && self.screen_timer.is_some()
        {
            self.cancel_screen_timer();
            self.screen_asked_at = None;
        }
    }

    /// Detaches `worker` if it is still the current socket.
    pub(super) fn detach_worker(&mut self, worker: &WorkerConn) {
        if self.worker_ws.as_ref() == Some(worker) {
            if self.is_tunnel_worker {
                self.last_snapshot = None;
            }
            self.cancel_screen_timer();
            self.turns.clear();
            self.worker_ws = None;
            self.bump_generation();
        }
    }

    /// Makes `ws` the session's connection and returns the one it replaces.
    pub(super) fn let_stand(
        &mut self,
        ws: &WorkerConn,
        arrival: Arrival,
        is_tunnel: bool,
    ) -> Option<WorkerConn> {
        self.cancel_screen_timer();
        self.awaiting_screen.clear();
        self.screen_asked_at = None;
        let before = self.worker_ws.replace(ws.clone());
        if before.as_ref() != Some(ws) {
            self.turns.clear();
            if self.is_tunnel_worker || is_tunnel {
                self.last_snapshot = None;
            }
            self.bump_generation();
        }
        self.worker_arrival = arrival;
        self.is_tunnel_worker = is_tunnel;
        // Whatever the previous connection announced, this one has not.
        self.hello_applied = false;
        before.filter(|before| before != ws)
    }

    /// Ends every lease, returning whether there was one.
    pub(super) fn clear_leases(&mut self) -> bool {
        let held = self.hijack_session.take().is_some() || self.hijack_owner.is_some();
        self.clear_owner();
        held
    }

    pub(super) fn push_event(&mut self, event: Arc<Event>, maxlen: usize) {
        self.events.push_back(event);
        self.trim_events(maxlen);
    }

    pub(super) fn trim_events(&mut self, maxlen: usize) {
        while self.events.len() > maxlen {
            self.events.pop_front();
        }
        if let Some(oldest) = self.events.front() {
            self.min_event_seq = event_seq(oldest);
        }
    }
}

/// An event's sequence number, 0 when it has none.
pub(super) fn event_seq(event: &Event) -> u64 {
    event
        .get("seq")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}
