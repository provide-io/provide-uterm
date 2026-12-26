// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a terminal has shown, or somebody has typed, until it is sent.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

/// What waits before a program has to. Counted in bytes, since keys come one at
/// a time: whoever types here must not have to wait, or Ctrl+C would.
const MOST: usize = 256 * 1024;

/// How far it has come.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Goes,
    /// Nothing comes any more, and what came is still handed on.
    Ended,
    /// Nobody is there who takes it.
    Closed,
}

struct State {
    /// Each is handed on as it was read.
    chunks: VecDeque<Vec<u8>>,
    /// Of all of them.
    size: usize,
    stage: Stage,
}

/// Bytes on their way from a thread that reads to a task that sends.
pub(super) struct Unread {
    state: Mutex<State>,
    room: Condvar,
    /// Told of everything that changes for whoever takes.
    news: watch::Sender<()>,
}

impl Unread {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                chunks: VecDeque::new(),
                size: 0,
                stage: Stage::Goes,
            }),
            room: Condvar::new(),
            news: watch::Sender::new(()),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds `chunk`, and blocks until there is room. Returns whether anybody
    /// wants more.
    pub(super) fn add(&self, chunk: &[u8]) -> bool {
        let is_full = |state: &mut State| state.stage == Stage::Goes && state.size >= MOST;
        let state = self.room.wait_while(self.state(), is_full);
        let mut state = state.unwrap_or_else(PoisonError::into_inner);
        if state.stage != Stage::Goes {
            return false;
        }
        state.size += chunk.len();
        state.chunks.push_back(chunk.to_vec());
        drop(state);
        self.news.send_replace(());
        true
    }

    /// Takes nothing any more. What came before is still handed on.
    pub(super) fn end(&self) {
        self.advance(Stage::Ended);
    }

    /// Nobody asks for more: whoever adds something need not wait.
    pub(super) fn close(&self) {
        self.advance(Stage::Closed);
    }

    fn advance(&self, stage: Stage) {
        let mut state = self.state();
        state.stage = state.stage.max(stage);
        drop(state);
        self.room.notify_all();
        self.news.send_replace(());
    }

    /// What comes next, or `None` after the last. Safe to cancel.
    pub(super) async fn next(&self) -> Option<Vec<u8>> {
        let mut news = self.news.subscribe();
        loop {
            {
                let mut state = self.state();
                if let Some(chunk) = state.chunks.pop_front() {
                    state.size -= chunk.len();
                    self.room.notify_all();
                    return Some(chunk);
                }
                if state.stage != Stage::Goes {
                    return None;
                }
            }
            // It never fails: the sender is here.
            let _ = news.changed().await;
        }
    }

    /// Waits until nothing comes any more.
    pub(super) async fn ended(&self) {
        let mut news = self.news.subscribe();
        while self.state().stage == Stage::Goes {
            let _ = news.changed().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn keys_do_not_wait_and_what_came_is_handed_on_to_the_end() {
        const KEYS: usize = 10_000;
        let unread = Unread::new();
        for _ in 0..KEYS {
            assert!(unread.add(b"k"));
        }
        unread.end();
        assert!(!unread.add(b"late"));
        for _ in 0..KEYS {
            assert_eq!(unread.next().await, Some(b"k".to_vec()));
        }
        assert_eq!(unread.next().await, None);
        unread.ended().await;
    }

    #[tokio::test]
    async fn whoever_adds_waits_for_room_or_the_end() {
        let unread = Unread::new();
        assert!(unread.add(&vec![0; MOST - 1]));
        assert!(unread.add(b"x"));
        let adding = |unread: &Arc<Unread>| {
            let unread = Arc::clone(unread);
            std::thread::spawn(move || unread.add(b"x"))
        };
        let waits = adding(&unread);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waits.is_finished());
        assert_eq!(unread.next().await.map(|chunk| chunk.len()), Some(MOST - 1));
        assert!(waits.join().expect("no panic"));

        assert!(unread.add(&vec![0; MOST]));
        let waits = adding(&unread);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waits.is_finished());
        unread.close();
        assert!(!waits.join().expect("no panic"));
        // It does not go back.
        unread.end();
        assert!(!unread.add(b"x"));
    }

    #[tokio::test]
    async fn news_wakes_whoever_waits() {
        let unread = Unread::new();
        let (next, ()) = tokio::join!(unread.next(), async { assert!(unread.add(b"x")) });
        assert_eq!(next, Some(b"x".to_vec()));
        let (next, (), ()) = tokio::join!(unread.next(), unread.ended(), async { unread.end() });
        assert_eq!(next, None);
    }
}
