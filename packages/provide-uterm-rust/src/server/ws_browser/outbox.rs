// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a browser is still to be sent, when it reads more slowly than its
//! session prints (Python `bridge/browser_outbox.py`).
//!
//! A send waits for as long as the browser does not read, and whoever sends to
//! a session sends to every browser of it. So each browser has an outbox: a
//! send that does not go out at once is left to it, the frames after it wait
//! there in order, and nobody else notices.
//!
//! While every browser of a session is well behind, whoever sends waits, so
//! that a program does not print faster than anybody can read. One that does
//! not read at all is not waited for.
//!
//! The outbox has a bound. Past it the terminal output in it is dropped, and so
//! is what follows, until the browser reads again: then it is sent the last
//! screen, and the worker is asked for a new one. The other frames are kept,
//! since nothing repeats them. A browser that is behind by the bound with those
//! alone, or reads nothing for the time after which an idle connection ends, is
//! closed; when it connects again, it is told everything anew.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::timeout;

use crate::controlchannel::{DLE, STX};
use crate::hub::{BrowserSocket, PrincipalRef, SocketError};
use crate::server::log_warn;

/// How many characters may wait for one browser.
pub(in crate::server) const MAX_WAITING_CHARS: usize = 1 << 20;
/// With how many it is well behind.
pub(in crate::server) const FAR_BEHIND_CHARS: usize = MAX_WAITING_CHARS / 4;
pub(in crate::server) const TOO_SLOW: u16 = 1013;
pub(in crate::server) const TOO_SLOW_REASON: &str = "reading too slowly";
/// How long a send is waited for before it is left to the outbox. One to a
/// browser that keeps up is done at once.
const PATIENCE: Duration = Duration::from_millis(20);
/// How long a sender waits for browsers that are all well behind; then those
/// that took nothing meanwhile are not reading. Less than the hub gives a send.
pub(in crate::server) const HOLD_UP: Duration = Duration::from_secs(2);
/// How long what waits may take to go out before a close.
const LAST_WORDS: Duration = Duration::from_secs(1);

type Sending = Pin<Box<dyn Future<Output = Result<(), SocketError>> + Send>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether `frame` is terminal output, which the next screen makes up for.
fn is_output(frame: &str) -> bool {
    // A quote within a string is escaped, so this is no text on the screen.
    let is_snapshot = |rest: &str| rest.trim_start().starts_with("\"snapshot\"");
    let control = frame
        .strip_prefix(DLE)
        .is_some_and(|rest| rest.starts_with(STX));
    !control || frame.split("\"type\":").skip(1).any(is_snapshot)
}

/// How a browser follows its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    KeepsUp,
    /// So much waits that no more should be printed if nobody else keeps up.
    FarBehind,
    /// It does not get all the output any more.
    NotReading,
}

/// How the browsers of one session follow it, and whether to print more.
pub(in crate::server) struct Pace {
    standings: Mutex<HashMap<u64, Standing>>,
    /// True while a browser keeps up, or none is reading.
    go_on: watch::Sender<bool>,
}

impl Pace {
    fn note(&self, id: u64, standing: Option<Standing>) {
        let mut standings = lock(&self.standings);
        match standing {
            Some(standing) => standings.insert(id, standing),
            None => standings.remove(&id),
        };
        let is_there = |standing| standings.values().any(|other| *other == standing);
        let go_on = is_there(Standing::KeepsUp) || !is_there(Standing::FarBehind);
        self.go_on
            .send_if_modified(|before| std::mem::replace(before, go_on) != go_on);
    }
}

/// The pace of every session that is watched.
#[derive(Default)]
pub(in crate::server) struct Paces(Mutex<Sessions>);

#[derive(Default)]
struct Sessions {
    paces: HashMap<String, Arc<Pace>>,
    joined: u64,
}

impl Paces {
    fn join(&self, session: &str) -> (Arc<Pace>, u64) {
        let mut sessions = lock(&self.0);
        sessions.joined += 1;
        let id = sessions.joined;
        let pace = sessions.paces.entry(session.to_owned()).or_insert_with(|| {
            Arc::new(Pace {
                standings: Mutex::default(),
                go_on: watch::Sender::new(true),
            })
        });
        pace.note(id, Some(Standing::KeepsUp));
        (Arc::clone(pace), id)
    }

    fn leave(&self, session: &str, pace: &Pace, id: u64) {
        let mut sessions = lock(&self.0);
        pace.note(id, None);
        if lock(&pace.standings).is_empty() {
            sessions.paces.remove(session);
        }
    }
}

/// Where a browser that missed output gets the screen from.
#[async_trait]
pub(in crate::server) trait Screens: Send + Sync {
    /// The frame of the last screen as this browser may see it.
    ///
    /// # Errors
    /// When it cannot be told what the browser may see.
    async fn last(&self) -> Result<Option<String>, String>;

    /// Asks the worker for a new one.
    async fn ask(&self);
}

struct Waiting {
    frame: String,
    characters: usize,
    output: bool,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Waiting>,
    /// Characters in `waiting`.
    characters: usize,
    /// A send is under way, or left to the writer.
    busy: bool,
    /// Output was dropped since the last screen.
    missed: bool,
    ended: bool,
    /// The connection under it is.
    broken: bool,
    /// Somebody else closes the connection, or it is over.
    closing: bool,
    /// The handler is done, and the session knows this browser no more.
    left: bool,
    /// It took nothing while a sender waited.
    stuck: bool,
    /// Frames that went out from here.
    taken: u64,
    writer: Option<AbortHandle>,
}

impl Queue {
    fn standing(&self) -> Standing {
        if self.stuck || self.missed || self.ended {
            Standing::NotReading
        } else if self.characters > FAR_BEHIND_CHARS {
            Standing::FarBehind
        } else {
            Standing::KeepsUp
        }
    }

    fn keep(&mut self, frame: &str) {
        let output = is_output(frame);
        if output && self.missed {
            return;
        }
        let characters = frame.chars().count();
        self.waiting.push_back(Waiting {
            frame: frame.to_owned(),
            characters,
            output,
        });
        self.characters += characters;
        if self.characters <= MAX_WAITING_CHARS {
            return;
        }
        let before = self.waiting.len();
        self.waiting.retain(|waiting| !waiting.output);
        self.missed |= self.waiting.len() < before;
        self.characters = self.waiting.iter().map(|waiting| waiting.characters).sum();
        if self.characters > MAX_WAITING_CHARS {
            self.end();
        }
    }

    fn end(&mut self) {
        self.ended = true;
        self.missed = false;
        self.waiting.clear();
        self.characters = 0;
    }
}

struct Shared {
    under: Arc<dyn BrowserSocket>,
    screens: Arc<dyn Screens>,
    idle_limit: Duration,
    queue: Mutex<Queue>,
    /// Whether a writer is at work.
    writing: watch::Sender<bool>,
    pace: Arc<Pace>,
    id: u64,
}

/// Sends to one browser in the place of the connection under it.
#[derive(Clone)]
pub(in crate::server) struct Outbox(Arc<Shared>);

/// Ends an outbox when the connection's handler is done.
pub(in crate::server) struct Attended {
    outbox: Outbox,
    paces: Arc<Paces>,
    session: String,
}

impl Attended {
    pub(in crate::server) fn outbox(&self) -> &Outbox {
        &self.outbox
    }
}

impl Drop for Attended {
    fn drop(&mut self) {
        let shared = &self.outbox.0;
        let mut queue = lock(&shared.queue);
        queue.end();
        (queue.closing, queue.left) = (true, true);
        if let Some(writer) = queue.writer.take() {
            writer.abort();
        }
        drop(queue);
        self.paces.leave(&self.session, &shared.pace, shared.id);
    }
}

/// The first send of a burst. Whoever sends may give up; the frame may not get
/// lost, so what is left of it goes to a writer.
struct First {
    outbox: Outbox,
    sending: Option<Sending>,
}

impl Drop for First {
    fn drop(&mut self) {
        self.outbox.go_on_with(self.sending.take());
    }
}

/// Says that the writer is done, however it ended.
struct Writing(Outbox);

impl Drop for Writing {
    fn drop(&mut self) {
        self.0 .0.writing.send_replace(false);
    }
}

/// Why a writer stops.
enum Stop {
    /// The connection is broken.
    Broken,
    /// The browser reads too slowly, or may not be shown the screen.
    Close(String),
}

impl Outbox {
    /// An outbox over `under` for a browser of `session`.
    pub(in crate::server) fn open(
        paces: &Arc<Paces>,
        session: &str,
        under: Arc<dyn BrowserSocket>,
        screens: Arc<dyn Screens>,
        idle_limit: Duration,
    ) -> Attended {
        let (pace, id) = paces.join(session);
        Attended {
            outbox: Self(Arc::new(Shared {
                under,
                screens,
                idle_limit,
                queue: Mutex::default(),
                writing: watch::Sender::new(false),
                pace,
                id,
            })),
            paces: Arc::clone(paces),
            session: session.to_owned(),
        }
    }

    /// Changes the queue, and what the session makes of this browser.
    fn change<T>(&self, change: impl FnOnce(&mut Queue) -> T) -> T {
        let mut queue = lock(&self.0.queue);
        let result = change(&mut queue);
        if !queue.left {
            self.0.pace.note(self.0.id, Some(queue.standing()));
        }
        result
    }

    fn begin(&self, frame: String) -> Sending {
        let under = Arc::clone(&self.0.under);
        Box::pin(async move { under.send_text(&frame).await })
    }

    /// After the first send: nothing more to do, or a writer for the rest.
    fn go_on_with(&self, sending: Option<Sending>) {
        let mut queue = lock(&self.0.queue);
        let done = sending.is_none() && queue.waiting.is_empty() && !queue.ended;
        if done || queue.closing {
            queue.busy = false;
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.0.writing.send_replace(true);
        let writing = Writing(self.clone());
        let writer = tokio::spawn(async move { writing.0.write(sending).await });
        queue.writer = Some(writer.abort_handle());
    }

    /// Waits while all of the session are well behind.
    async fn hold_up(&self) {
        let taken = lock(&self.0.queue).taken;
        let mut go_on = self.0.pace.go_on.subscribe();
        let waited = timeout(HOLD_UP, go_on.wait_for(|go_on| *go_on)).await;
        if waited.is_err() {
            self.change(|queue| queue.stuck = queue.taken == taken);
        }
    }

    async fn in_time(&self, sending: Sending) -> Result<(), Stop> {
        match timeout(self.0.idle_limit, sending).await {
            Ok(Ok(())) => {
                self.change(|queue| {
                    queue.taken += 1;
                    queue.stuck = false;
                });
                Ok(())
            }
            Ok(Err(_)) => Err(Stop::Broken),
            Err(_) => Err(Stop::Close("it read nothing for too long".to_owned())),
        }
    }

    /// Sends what waits, one after the other, until nothing does.
    async fn write(&self, first: Option<Sending>) {
        let stop = match self.write_all(first).await {
            Ok(()) => return,
            Err(stop) => stop,
        };
        let closing = self.change(|queue| {
            queue.end();
            queue.broken = matches!(stop, Stop::Broken);
            queue.closing
        });
        if let (Stop::Close(why), false) = (stop, closing) {
            log_warn(&format!("browser_outbox_ended reason={why}"));
            // It is dropped after this in any case.
            let _ = self.0.under.close(TOO_SLOW, TOO_SLOW_REASON).await;
        }
    }

    async fn write_all(&self, first: Option<Sending>) -> Result<(), Stop> {
        if let Some(first) = first {
            self.in_time(first).await?;
        }
        loop {
            enum Next {
                Screen,
                Frame(String),
                Nothing,
            }
            let next = self.change(|queue| {
                if queue.ended {
                    return Err(Stop::Close("too much waited for it".to_owned()));
                }
                if queue.missed {
                    return Ok(Next::Screen);
                }
                let Some(waiting) = queue.waiting.pop_front() else {
                    queue.busy = false;
                    queue.writer = None;
                    return Ok(Next::Nothing);
                };
                queue.characters -= waiting.characters;
                Ok(Next::Frame(waiting.frame))
            });
            match next? {
                Next::Nothing => return Ok(()),
                Next::Frame(frame) => self.in_time(self.begin(frame)).await?,
                Next::Screen => {
                    let screen = self.0.screens.last().await.map_err(Stop::Close)?;
                    // What comes from here on is newer than that screen.
                    self.change(|queue| queue.missed = false);
                    if let Some(screen) = screen {
                        self.in_time(self.begin(screen)).await?;
                    }
                    self.0.screens.ask().await;
                }
            }
        }
    }

    /// Whether the connection ends because the browser read too slowly.
    pub(in crate::server) fn too_slow(&self) -> bool {
        let queue = lock(&self.0.queue);
        queue.ended && !queue.broken && !queue.closing
    }

    /// Lets what waits go out, for a moment, and takes nothing more.
    pub(in crate::server) async fn last_words(&self) {
        let mut writing = self.0.writing.subscribe();
        // The rest is dropped.
        let _ = timeout(LAST_WORDS, writing.wait_for(|writing| !*writing)).await;
        self.change(|queue| {
            queue.end();
            queue.closing = true;
        });
    }
}

#[async_trait]
impl BrowserSocket for Outbox {
    fn only_watches(&self) -> bool {
        self.0.under.only_watches()
    }

    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        enum Now {
            Refused,
            Kept,
            Send,
        }
        let now = self.change(|queue| {
            if queue.ended {
                Now::Refused
            } else if queue.busy {
                queue.keep(payload);
                Now::Kept
            } else {
                queue.busy = true;
                Now::Send
            }
        });
        match now {
            Now::Refused => return Err(SocketError(TOO_SLOW_REASON.to_owned())),
            Now::Kept => {
                self.hold_up().await;
                return Ok(());
            }
            Now::Send => {}
        }
        let mut first = First {
            outbox: self.clone(),
            sending: Some(self.begin(payload.to_owned())),
        };
        let Some(sending) = &mut first.sending else {
            return Ok(());
        };
        match timeout(PATIENCE, sending).await {
            Ok(sent) => {
                first.sending = None;
                sent
            }
            // It goes on without anybody waiting for it.
            Err(_) => Ok(()),
        }
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        self.last_words().await;
        self.0.under.close(code, reason).await
    }

    fn principal(&self) -> Option<PrincipalRef> {
        self.0.under.principal()
    }
}

#[cfg(test)]
#[path = "outbox_tests.rs"]
mod tests;
