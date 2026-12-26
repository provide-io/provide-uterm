// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is open with a right, and ends with it. The rules are in
//! `docs/security-considerations.md`; the corpus `withdrawn` holds every port
//! to them.
//!
//! A terminal, a console, an event stream, a request that waits, a lease and
//! the agent of a tunnel were each let in once. Every one of them is a
//! [`Visit`], and [`Visits`] has it judged again when something about its
//! session, its link or its key changes, when a sign-in runs out, and every
//! [`RECHECK_EVERY`] for what changes elsewhere. Whoever has less left than
//! they were let in with is ended, and comes back with what they may.
//!
//! A judge that gets no answer has not heard a no. It is asked again after
//! longer and longer pauses, and only when there was no answer at all for
//! [`GIVE_UP_AFTER_S`] does what it should have judged end.

mod doors;
mod judge;
mod lease;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::hub::SharedClock;
use crate::server::{log_info, log_warn, SessionListener};
use crate::serverauth::{Principal, Role};

pub(in crate::server) use doors::{door_of, guard, Visiting};
pub(in crate::server) use judge::SessionJudge;
pub(in crate::server) use lease::Came;

/// How long whatever is open goes unjudged at most.
const RECHECK_EVERY: Duration = Duration::from_secs(60);
/// How long nobody answers before everything ends that depends on the answer.
const GIVE_UP_AFTER_S: f64 = 300.0;
const FIRST_RETRY_S: f64 = 1.0;

/// The link that opened this is good no more. 4410 echoes HTTP 410: the grant
/// existed, exists no longer, and nothing is gained by connecting again.
pub(in crate::server) const LINK_ENDED_CODE: u16 = 4410;
/// Generic on purpose: whoever embeds this knows why and can say so.
pub(in crate::server) const LINK_ENDED_REASON: &str = "viewer access revoked";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a visit ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) enum Cause {
    /// The link that opened it is good no more.
    Link,
    /// They may do less than what it was opened for; connecting again gives
    /// them what is left.
    Changed,
    /// Whoever knows whether they still may did not say.
    Unanswered,
    /// The sign-in has run out that it was opened with.
    SignedOut,
    /// The token that an agent runs its tunnel with is good no more.
    Tunnel,
}

impl Cause {
    /// The code and the reason a socket is closed with.
    pub(in crate::server) fn close(self) -> (u16, &'static str) {
        match self {
            Self::Link => (LINK_ENDED_CODE, LINK_ENDED_REASON),
            Self::Changed => (4403, "your access to this session has changed"),
            Self::Unanswered => (4403, "your access to this session cannot be checked"),
            Self::SignedOut => (4401, "your sign-in has ended"),
            Self::Tunnel => (
                LINK_ENDED_CODE,
                "the token of this tunnel is no longer valid",
            ),
        }
    }

    /// The type of the event that an event stream sends last; no agent has one.
    fn event(self) -> Option<&'static str> {
        match self {
            Self::Link => Some("viewer_access_revoked"),
            Self::Changed | Self::Unanswered => Some("access_changed"),
            Self::SignedOut => Some("sign_in_ended"),
            Self::Tunnel => None,
        }
    }
}

/// How a visit ends: the close of a socket, or the refusal of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::server) struct End {
    pub(in crate::server) cause: Cause,
    pub(super) status: u16,
    pub(super) detail: String,
}

impl End {
    fn new(cause: Cause) -> Self {
        let (status, detail) = match cause {
            Cause::SignedOut => (401, "authentication required"),
            _ => (403, "insufficient privileges"),
        };
        Self::with(cause, status, detail)
    }

    fn with(cause: Cause, status: u16, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            cause,
            status,
            detail,
        }
    }
}

/// How long to go on without an answer.
#[derive(Debug, Default)]
struct Patience(Option<Silence>);

#[derive(Debug)]
struct Silence {
    since: f64,
    pause: f64,
}

impl Patience {
    /// There was an answer, and all is forgotten.
    fn answered(&mut self) {
        self.0 = None;
    }

    /// How many seconds to wait before asking again, after no answer at `now`;
    /// `None` once it is enough.
    fn pause(&mut self, now: f64) -> Option<f64> {
        let silence = self.0.get_or_insert(Silence {
            since: now,
            pause: FIRST_RETRY_S,
        });
        let left = silence.since + GIVE_UP_AFTER_S - now;
        if left <= 0.0 {
            return None;
        }
        let pause = silence.pause.min(left);
        silence.pause = (silence.pause * 2.0).min(RECHECK_EVERY.as_secs_f64());
        Some(pause)
    }
}

/// What somebody came through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) enum Door {
    Terminal,
    /// A graphical console.
    Console,
    /// An event stream, or a request that waits.
    Reader,
    /// A lease taken over HTTP.
    Lease,
    /// The program that runs a tunnel. It has the tunnel's own token and no
    /// other right to it, whoever a proxy says that it is.
    Agent,
}

/// As what somebody was let in to a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) struct Admission {
    pub(in crate::server) role: Role,
    /// The session had no definition.
    pub(in crate::server) adhoc: bool,
}

/// Who is there, and what they came with.
#[derive(Debug, Clone, Default)]
pub(in crate::server) struct Who {
    pub(in crate::server) principal: Option<Arc<Principal>>,
    /// The token of the link, as its cookie held it.
    pub(in crate::server) link_token: Option<String>,
    /// The tunnel's own token. Whoever came with the one for every worker has
    /// none.
    pub(in crate::server) agent_token: Option<String>,
    pub(in crate::server) admission: Option<Admission>,
    /// Whether they are not of the session's tenant, once that is known.
    pub(in crate::server) only_watches: Option<bool>,
}

impl Who {
    fn holder(&self) -> Option<String> {
        let principal = self.principal.as_ref()?;
        Some(principal.holder(self.link_token.as_deref()))
    }

    /// Whether they were told of the people in the session, as nobody is who
    /// only watches a public one.
    fn was_among_them(&self) -> bool {
        self.only_watches == Some(false)
    }
}

/// The lease that a visit at [`Door::Lease`] is about.
struct Lease {
    hijack_id: String,
    /// Nobody closes one that was given back or has run out.
    is_gone: Box<dyn Fn() -> bool + Send + Sync>,
}

/// One thing that is open.
pub(in crate::server) struct Visit {
    number: u64,
    session_id: String,
    door: Door,
    who: Mutex<Who>,
    end: watch::Sender<Option<End>>,
    /// Something has changed that it has not been judged by.
    changed: watch::Sender<bool>,
    /// Whether it is watched from now on.
    settled: tokio::sync::Mutex<bool>,
    watching: Mutex<Option<AbortHandle>>,
    closed: watch::Sender<bool>,
    lease: Option<Lease>,
}

impl std::fmt::Debug for Visit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Visit")
            .field("session_id", &self.session_id)
            .field("door", &self.door)
            .finish_non_exhaustive()
    }
}

impl Visit {
    fn new(number: u64, session_id: &str, door: Door, who: Who, lease: Option<Lease>) -> Self {
        Self {
            number,
            session_id: session_id.to_owned(),
            door,
            who: Mutex::new(who),
            end: watch::Sender::new(None),
            changed: watch::Sender::new(false),
            settled: tokio::sync::Mutex::default(),
            watching: Mutex::default(),
            closed: watch::Sender::new(false),
            lease,
        }
    }

    fn who(&self) -> Who {
        lock(&self.who).clone()
    }

    /// See [`BrowserSocket::holder`](crate::hub::BrowserSocket::holder).
    pub(in crate::server) fn holder(&self) -> Option<String> {
        lock(&self.who).holder()
    }

    /// Notes what has become known of who is there.
    pub(in crate::server) fn note(&self, note: impl FnOnce(&mut Who)) {
        note(&mut lock(&self.who));
    }

    /// How it ended, if it has.
    pub(in crate::server) fn end(&self) -> Option<End> {
        self.end.borrow().clone()
    }

    /// Waits until it has ended.
    pub(in crate::server) async fn ended(&self) -> End {
        let mut end = self.end.subscribe();
        loop {
            if let Some(end) = end.borrow_and_update().clone() {
                return end;
            }
            // The sender lives in `self`, so waiting cannot fail.
            let _ = end.changed().await;
        }
    }

    /// Ends it now. `false` if it was ended before, which is how it stays.
    fn finish(&self, end: End) -> bool {
        let ended = self.end.send_if_modified(|ended| {
            let is_new = ended.is_none();
            ended.get_or_insert(end);
            is_new
        });
        if ended {
            self.change();
        }
        ended
    }

    fn change(&self) {
        self.changed.send_replace(true);
    }

    /// Waits until nothing is open any more.
    async fn closed(&self) {
        // As in `ended`.
        let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
    }

    /// Whether this is about a lease that nobody has any more.
    fn is_gone(&self) -> bool {
        self.lease.as_ref().is_some_and(|lease| (lease.is_gone)())
    }

    async fn changed(&self) {
        // As in `ended`.
        let _ = self.changed.subscribe().wait_for(|changed| *changed).await;
    }
}

/// Whoever knows whether a visit may go on did not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoAnswer;

/// Knows what is left of a right.
#[async_trait]
trait Judge: Send + Sync {
    /// Whether it has been decided that `visit` may be.
    fn let_in(&self, visit: &Visit) -> bool;

    /// Whether the link, the key or the sign-in that opened `visit` is good no
    /// more; nobody has to be asked.
    fn lost(&self, visit: &Visit) -> bool;

    /// Whether `visit` is a viewer's of the session whose tokens were revoked.
    fn cut_off(&self, visit: &Visit) -> bool;

    /// In how many seconds a link, key or sign-in of `visit` expires; infinity
    /// if none does.
    fn good_for_s(&self, visit: &Visit) -> f64;

    /// How `visit` ends, if it does.
    async fn judge(&self, visit: &Visit) -> Result<Option<End>, NoAnswer>;
}

/// The shorter one of `pause` and `seconds`, which may be infinite.
fn sooner(pause: Duration, seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).map_or(pause, |until| until.min(pause))
}

#[derive(Default)]
struct Table {
    next: u64,
    open: HashMap<String, Vec<Arc<Visit>>>,
}

/// Everything that is open.
pub(in crate::server) struct Visits {
    judge: Box<dyn Judge>,
    clock: SharedClock,
    table: Mutex<Table>,
}

impl std::fmt::Debug for Visits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Visits").finish_non_exhaustive()
    }
}

impl Visits {
    pub(in crate::server) fn new(judge: SessionJudge, clock: SharedClock) -> Arc<Self> {
        Self::with(Box::new(judge), clock)
    }

    fn with(judge: Box<dyn Judge>, clock: SharedClock) -> Arc<Self> {
        Arc::new(Self {
            judge,
            clock,
            table: Mutex::default(),
        })
    }

    /// What has a registry tell of its sessions. It keeps nobody alive: the
    /// judge asks that very registry.
    pub(in crate::server) fn listener(self: &Arc<Self>) -> Arc<dyn SessionListener> {
        Arc::new(Listener(Arc::downgrade(self)))
    }

    fn of(&self, session_id: &str) -> Vec<Arc<Visit>> {
        let table = lock(&self.table);
        table.open.get(session_id).cloned().unwrap_or_default()
    }

    // -- coming and going -------------------------------------------------

    /// Somebody is at the door. From here on no change goes past them.
    pub(in crate::server) fn open(self: &Arc<Self>, session_id: &str, door: Door) -> Open {
        self.enter(session_id, door, Who::default(), None)
    }

    fn enter(
        self: &Arc<Self>,
        session_id: &str,
        door: Door,
        who: Who,
        lease: Option<Lease>,
    ) -> Open {
        let mut table = lock(&self.table);
        table.next += 1;
        let visit = Visit::new(table.next, session_id, door, who, lease);
        let visit = Arc::new(visit);
        let of_session = table.open.entry(session_id.to_owned()).or_default();
        of_session.push(Arc::clone(&visit));
        Open(Visitor {
            visits: Arc::clone(self),
            visit,
        })
    }

    fn close(&self, visit: &Visit) {
        let mut table = lock(&self.table);
        if let Some(visits) = table.open.get_mut(&visit.session_id) {
            visits.retain(|other| other.number != visit.number);
            if visits.is_empty() {
                table.open.remove(&visit.session_id);
            }
        }
        drop(table);
        visit.closed.send_replace(true);
        if let Some(watching) = lock(&visit.watching).take() {
            watching.abort();
        }
    }

    /// Whether an agent is there that came with the tunnel's own token.
    pub(in crate::server) fn has_agent(&self, session_id: &str) -> bool {
        let of_session = self.of(session_id);
        let mut agents = of_session.iter().filter(|visit| visit.door == Door::Agent);
        agents.any(|agent| agent.who().agent_token.is_some())
    }

    // -- what changes ------------------------------------------------------

    /// The session, or the links to it, are not what they were.
    pub(in crate::server) fn session_changed(&self, session_id: &str) {
        for visit in self.of(session_id) {
            visit.change();
        }
    }

    /// What was open is of another session, that had this id before.
    fn session_created(&self, session_id: &str) {
        for visit in self.of(session_id) {
            visit.finish(End::new(Cause::Changed));
        }
    }

    /// Something is good no more that may have opened anything, such as an API
    /// key.
    pub(in crate::server) fn right_withdrawn(&self) {
        let every: Vec<_> = lock(&self.table).open.values().flatten().cloned().collect();
        for visit in every {
            if self.judge.lost(&visit) {
                visit.change();
            }
        }
    }

    /// Ends what viewers have open whose tokens were just revoked, and says how
    /// much that was.
    pub(in crate::server) fn viewers_revoked(&self, session_id: &str) -> usize {
        let visits = self.of(session_id).into_iter();
        let ended =
            visits.filter(|visit| self.judge.cut_off(visit) && visit.finish(End::new(Cause::Link)));
        ended.count()
    }

    // -- judging -----------------------------------------------------------

    fn until_next(&self, visit: &Visit, pause: Duration) -> Duration {
        sooner(pause, self.judge.good_for_s(visit))
    }

    /// Has `visit` watched from now on, if it was let in.
    ///
    /// Nothing that changed while it was decided is lost: then it is judged
    /// once more before anything goes out to it.
    async fn settle(self: &Arc<Self>, visit: &Arc<Visit>) {
        let mut settled = visit.settled.lock().await;
        if *settled || visit.end().is_some() || !self.judge.let_in(visit) {
            return;
        }
        let mut patience = Patience::default();
        let mut wait = self.until_next(visit, RECHECK_EVERY);
        let is_changed = *visit.changed.borrow();
        if is_changed || self.judge.lost(visit) || self.judge.cut_off(visit) {
            wait = self.look(visit, &mut patience).await;
        }
        if visit.end().is_none() {
            *settled = true;
            let watching = Arc::clone(self).keep_watching(Arc::clone(visit), patience, wait);
            let watching = tokio::spawn(watching).abort_handle();
            lock(&visit.watching).replace(watching);
        }
    }

    async fn keep_watching(
        self: Arc<Self>,
        visit: Arc<Visit>,
        mut patience: Patience,
        mut wait: Duration,
    ) {
        while visit.end().is_none() {
            let _ = tokio::time::timeout(wait, visit.changed()).await;
            if visit.is_gone() {
                self.close(&visit);
                return;
            }
            if visit.end().is_none() {
                wait = self.look(&visit, &mut patience).await;
            }
        }
    }

    /// Judges `visit`, and ends it if that is the verdict; how long until the
    /// next time.
    async fn look(&self, visit: &Visit, patience: &mut Patience) -> Duration {
        // Before anybody is asked: what changes meanwhile is asked about again.
        visit.changed.send_replace(false);
        let unjudged = Unjudged(Some(visit));
        let verdict = self.judge.judge(visit).await;
        unjudged.done();
        let (session_id, door) = (&visit.session_id, visit.door);
        let Ok(end) = verdict else {
            let pause = patience.pause(self.clock.monotonic());
            log_warn(&format!(
                "withdrawal_no_answer session_id={session_id} door={door:?} again_in_s={pause:?}"
            ));
            if pause.is_none() {
                visit.finish(End::new(Cause::Unanswered));
            }
            return self.until_next(visit, sooner(RECHECK_EVERY, pause.unwrap_or_default()));
        };
        patience.answered();
        if let Some(end) = end {
            let (code, _) = end.cause.close();
            if visit.finish(end) {
                log_info(&format!(
                    "withdrawal_ended session_id={session_id} door={door:?} code={code}"
                ));
            }
        }
        self.until_next(visit, RECHECK_EVERY)
    }
}

struct Listener(Weak<Visits>);

impl SessionListener for Listener {
    fn created(&self, session_id: &str) {
        if let Some(visits) = self.0.upgrade() {
            visits.session_created(session_id);
        }
    }

    fn changed(&self, session_id: &str) {
        if let Some(visits) = self.0.upgrade() {
            visits.session_changed(session_id);
        }
    }
}

/// A visit that is being judged. When nobody waits for the verdict any more it
/// is to be judged again.
struct Unjudged<'a>(Option<&'a Visit>);

impl Unjudged<'_> {
    fn done(mut self) {
        self.0 = None;
    }
}

impl Drop for Unjudged<'_> {
    fn drop(&mut self) {
        if let Some(visit) = self.0 {
            visit.change();
        }
    }
}

/// A visit and those it is one of.
#[derive(Debug, Clone)]
pub(in crate::server) struct Visitor {
    visits: Arc<Visits>,
    visit: Arc<Visit>,
}

impl std::ops::Deref for Visitor {
    type Target = Visit;

    fn deref(&self) -> &Visit {
        &self.visit
    }
}

impl Visitor {
    /// See [`Visits::settle`].
    pub(in crate::server) async fn settle(&self) {
        self.visits.settle(&self.visit).await;
    }

    /// Waits until something has changed, or it is time to look again. It is
    /// known who is there, and they may wait for long before anything is said
    /// to them.
    async fn unsettled(&self) {
        let wait = self.visits.until_next(&self.visit, RECHECK_EVERY);
        if tokio::time::timeout(wait, self.visit.changed())
            .await
            .is_err()
        {
            self.visit.change();
        }
    }
}

/// A visit that is over when this is dropped.
#[derive(Debug)]
pub(in crate::server) struct Open(Visitor);

impl std::ops::Deref for Open {
    type Target = Visitor;

    fn deref(&self) -> &Visitor {
        &self.0
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.0.visits.close(&self.0.visit);
    }
}
