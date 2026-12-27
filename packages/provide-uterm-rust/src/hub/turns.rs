// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Advisory turns for collaborating browsers. Only the sender sees
//! queued text. Accepting a replay goes through ordinary input authorization.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::encode::object;
use super::models::WorkerTermState;
use super::{Arrival, BrowserConn, Event, Role, TermHub};
use crate::bridge::InputMode;
use crate::deckmux::{
    encode_keys_display, make_control_transfer, PresenceStore, TransferReason, MAX_QUEUED_USERS,
    MAX_QUEUE_LENGTH,
};
use crate::serverconfig::{KeystrokeQueue, SessionDefinition};

#[derive(Clone, Copy)]
pub(crate) struct Collaboration {
    pub(crate) auto_transfer_idle_s: i64,
    pub(crate) keystroke_queue: KeystrokeQueue,
    pub(crate) keystroke_replay_confirm: Option<bool>,
}

impl Collaboration {
    pub(crate) fn for_session(session: Option<&SessionDefinition>) -> Option<Self> {
        match session {
            Some(s) => s.presence.then_some(Self {
                auto_transfer_idle_s: s.auto_transfer_idle_s,
                keystroke_queue: s.keystroke_queue,
                keystroke_replay_confirm: Some(s.keystroke_replay_confirm),
            }),
            None => Some(Self {
                auto_transfer_idle_s: 30,
                keystroke_queue: KeystrokeQueue::Display,
                keystroke_replay_confirm: None,
            }),
        }
    }
}

#[derive(Clone)]
struct Participant {
    socket: BrowserConn,
    user: String,
    keys: String,
}

#[derive(Clone, Default)]
pub(super) struct Turns {
    tabs: HashMap<BrowserConn, String>,
    revision: u64,
    store: Option<Arc<PresenceStore>>,
    owner: Option<Participant>,
    waiting: VecDeque<Participant>,
    idle_at: f64,
    idle_limit: f64,
    replay: bool,
    warned: bool,
    timer: Option<CancellationToken>,
}

fn eligible(state: &WorkerTermState, who: &BrowserConn) -> bool {
    match state.browsers.get(who) {
        Some(Role::Admin) => true,
        Some(Role::Operator) => state.input_mode == InputMode::Open,
        _ => false,
    }
}

struct Notice {
    recipients: Vec<BrowserConn>,
    revision: u64,
    frame: Event,
    public: Option<Event>,
}

impl Turns {
    fn cancel(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.cancel();
        }
    }

    pub(super) fn clear(&mut self) {
        self.cancel();
        if let Some(store) = &self.store {
            store.clear_owner();
        }
        *self = Self {
            revision: self.revision.wrapping_add(1),
            tabs: std::mem::take(&mut self.tabs),
            ..Self::default()
        };
    }

    fn holds(&self, socket: &BrowserConn) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|p| self.tabs.get(socket) == Some(&p.user))
    }

    pub(super) fn leave(&mut self, socket: &BrowserConn) {
        self.waiting.retain(|p| p.socket != *socket);
        self.tabs.remove(socket);
        if let Some(owner) = &mut self.owner {
            if owner.socket == *socket {
                if let Some((other, _)) = self.tabs.iter().find(|(_, name)| **name == owner.user) {
                    owner.socket = other.clone();
                } else {
                    self.owner = None;
                    self.revision = self.revision.wrapping_add(1);
                    if let Some(store) = &self.store {
                        store.clear_owner();
                    }
                }
            }
        }
        if self.waiting.is_empty() || self.owner.is_none() {
            self.cancel();
        }
    }

    fn queue(&mut self, person: Participant, keys: &str) -> Option<Notice> {
        let index = self.waiting.iter().position(|p| p.socket == person.socket);
        let pending = if let Some(index) = index {
            self.waiting.get_mut(index)?
        } else {
            if self.waiting.len() >= MAX_QUEUED_USERS {
                return None;
            }
            self.waiting.push_back(person);
            self.waiting.back_mut()?
        };
        if keys.is_empty() {
            return None;
        }
        let mut suffix = keys
            .chars()
            .rev()
            .chain(pending.keys.chars().rev())
            .take(MAX_QUEUE_LENGTH)
            .collect::<Vec<_>>();
        suffix.reverse();
        pending.keys = suffix.into_iter().collect();
        Some(Notice {
            recipients: vec![pending.socket.clone()],
            revision: self.revision,
            frame: object(
                json!({"type":"presence_update","user_id":pending.user,"queued_keys":encode_keys_display(&pending.keys)}),
            ),
            public: None,
        })
    }

    fn transfer(
        &mut self,
        mut next: Option<Participant>,
        now: f64,
        reason: TransferReason,
    ) -> Option<Notice> {
        let previous = self.owner.take();
        let target = next.as_ref().or(previous.as_ref())?.socket.clone();
        let from = previous.as_ref().map_or("", |p| p.user.as_str());
        let to = next.as_ref().map_or("", |p| p.user.as_str());
        if let Some(store) = &self.store {
            if next.is_some() {
                store.set_owner(to);
            } else {
                store.clear_owner();
            }
        }
        let public = make_control_transfer(from, to, reason, "");
        let mut frame = public.clone();
        self.waiting.retain(|peer| peer.user != to);
        if let Some(person) = &mut next {
            let keys = std::mem::take(&mut person.keys);
            let sent = if self.replay {
                keys
            } else {
                encode_keys_display(&keys)
            };
            frame.insert("queued_keys".into(), sent.into());
        }
        self.owner = next;
        self.revision = self.revision.wrapping_add(1);
        self.idle_at = now;
        self.warned = false;
        Some(Notice {
            recipients: vec![target],
            revision: self.revision,
            frame,
            public: Some(public),
        })
    }

    fn start_timer(&mut self) -> Option<CancellationToken> {
        if self.timer.is_some()
            || self.waiting.is_empty()
            || self.idle_limit <= 0.0
            || self.owner.is_none()
        {
            return None;
        }
        let token = CancellationToken::new();
        self.timer = Some(token.clone());
        Some(token)
    }
}

fn prune(st: &mut WorkerTermState) {
    while st
        .turns
        .waiting
        .front()
        .is_some_and(|p| !eligible(st, &p.socket))
    {
        st.turns.waiting.pop_front();
    }
}

impl TermHub {
    pub(crate) fn join_turns(&self, id: &str, socket: &BrowserConn, user: &str) {
        self.with_worker(id, |st, _| {
            st.turns.tabs.insert(socket.clone(), user.to_owned());
        });
    }

    pub(crate) fn turn_activity(&self, id: &str, socket: &BrowserConn) {
        self.with_worker(id, |st, now| {
            if st.turns.holds(socket) && eligible(st, socket) {
                st.turns.idle_at = now;
                st.turns.warned = false;
            }
        });
    }

    pub(crate) async fn collaborate(
        &self,
        id: &str,
        socket: &BrowserConn,
        user: &str,
        settings: Collaboration,
        store: Arc<PresenceStore>,
        frame: &Event,
    ) {
        let Some(Some((notice, timer, arrival))) = self.with_worker(id, |st, now| {
            if !eligible(st, socket) {
                return None;
            }
            prune(st);
            let person = Participant {
                socket: socket.clone(),
                user: user.to_owned(),
                keys: String::new(),
            };
            let turn = &mut st.turns;
            turn.store = Some(store);
            turn.idle_limit =
                Duration::from_secs(settings.auto_transfer_idle_s.unsigned_abs()).as_secs_f64();
            turn.replay = settings.keystroke_queue == KeystrokeQueue::Replay;
            let notice = if frame["type"] == "queued_input" {
                let keys = frame.get("keys")?.as_str()?;
                if keys.is_empty() || turn.holds(socket) {
                    return None;
                }
                turn.queue(person, keys)
            } else if turn.owner.is_none() || turn.holds(socket) {
                let next = if turn.owner.is_none() {
                    let pending = turn.waiting.iter().position(|p| p.socket == *socket);
                    Some(
                        pending
                            .and_then(|i| turn.waiting.remove(i))
                            .unwrap_or(person),
                    )
                } else {
                    None
                };
                turn.cancel();
                turn.transfer(next, now, TransferReason::Handover)
            } else {
                turn.queue(person, "")
            };
            Some((notice, turn.start_timer(), st.worker_arrival))
        }) else {
            return;
        };
        if let Some(notice) = notice {
            self.announce_turn(id, arrival, notice).await;
        }
        if let Some(timer) = timer {
            let hub = self.clone();
            let worker = id.to_owned();
            self.spawn_background(async move {
                hub.wait_for_turn(&worker, arrival, &timer).await;
            });
        }
    }

    async fn announce_turn(&self, id: &str, arrival: Arrival, notice: Notice) {
        let current = |st: &WorkerTermState| {
            st.worker_arrival == arrival && st.turns.revision == notice.revision
        };
        if let Some(public) = notice.public {
            let _ = self
                .broadcast_while(
                    id,
                    &public,
                    |ws| !notice.recipients.contains(ws) && !ws.socket().only_watches(),
                    current,
                )
                .await;
        }
        // The public send can yield to a disconnect, role change, or another
        // transfer. Check that the same turn is still current before delivery.
        let _ = self
            .broadcast_while(
                id,
                &notice.frame,
                |ws| notice.recipients.contains(ws) && !ws.socket().only_watches(),
                |st| current(st) && notice.recipients.iter().any(|ws| eligible(st, ws)),
            )
            .await;
    }

    async fn wait_for_turn(&self, id: &str, arrival: Arrival, timer: &CancellationToken) {
        loop {
            let Some(Some((notice, delay))) = self.with_worker(id, |st, now| {
                if st.worker_arrival != arrival || timer.is_cancelled() {
                    return None;
                }
                prune(st);
                let turn = &mut st.turns;
                let Some(first) = turn.waiting.front() else {
                    turn.cancel();
                    return None;
                };
                let left = turn.idle_limit - (now - turn.idle_at);
                if left <= 0.0 || turn.owner.is_none() {
                    let next = turn.waiting.pop_front();
                    return Some((turn.transfer(next, now, TransferReason::AutoIdle), 0.0));
                }
                let owner = turn.owner.as_ref()?;
                if left <= 10.0 && !turn.warned {
                    turn.warned = true;
                    let frame = object(
                        json!({"type":"auto_transfer_warning","from_user_id":owner.user,
                        "to_user_id":first.user,"seconds_remaining":Duration::from_secs_f64(left.ceil()).as_secs()}),
                    );
                    return Some((
                        Some(Notice {
                            recipients: turn.tabs.iter().filter(|(_, user)| **user == owner.user).map(|(ws, _)| ws.clone()).collect(),
                            revision: turn.revision,
                            frame,
                            public: None,
                        }),
                        left,
                    ));
                }
                Some((None, if turn.warned { left } else { left - 10.0 }))
            }) else {
                return;
            };
            if let Some(notice) = notice {
                self.announce_turn(id, arrival, notice).await;
            }
            if delay > 0.0 {
                tokio::select! {
                    () = timer.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_secs_f64(delay.min(86_400.0))) => {}
                }
            }
        }
    }
}
