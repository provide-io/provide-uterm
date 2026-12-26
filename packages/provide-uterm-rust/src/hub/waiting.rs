// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a browser is still to be told (Python `browser_outbox.py`,
//! `hub/startup_backlog.py`).
//!
//! The hello, the state of the hijack, who is there and the last screen come
//! first when a browser connects, and each is as of its registration. So
//! whatever is broadcast after that is in none of them, and is held for the
//! browser until it has them: output in its order, up to the screen that stands
//! for it.
//!
//! Two are not held as they are. Of the states of a hijack only that there was
//! one, because its owner is "me" for one browser and "other" for the rest, so
//! it is made when it is delivered. And a `presence_update` not at all: it says
//! where a cursor is, and the next one says it again.
//!
//! What is held has the bound of a slow browser's outbox, and past it the same
//! happens: output gives way to the last screen, and a browser for which too
//! much is left even so is closed.

use std::collections::VecDeque;
use std::sync::Arc;

use super::encode::kind;
use super::eventbus::Event;

/// How many characters may wait for one browser.
pub(crate) const MAX_WAITING_CHARS: usize = 1 << 20;
/// How the connection of a browser ends for which more is to wait.
pub(crate) const TOO_SLOW: u16 = 1013;
pub(crate) const TOO_SLOW_REASON: &str = "reading too slowly";

/// Held without its content, which differs from browser to browser: it is made
/// when it is sent.
pub(super) const HIJACK_STATE: &str = "hijack_state";

#[derive(Debug)]
struct Held<T> {
    frame: T,
    /// How long it is as it is sent.
    characters: usize,
    /// Terminal output, which the next screen makes up for.
    output: bool,
}

/// The frames that wait for one browser, in order, within
/// [`MAX_WAITING_CHARS`].
#[derive(Debug)]
pub(crate) struct Waiting<T> {
    frames: VecDeque<Held<T>>,
    characters: usize,
    /// Output was dropped, for which the last screen is to be sent.
    pub(crate) missed: bool,
}

impl<T> Default for Waiting<T> {
    fn default() -> Self {
        Self {
            frames: VecDeque::new(),
            characters: 0,
            missed: false,
        }
    }
}

impl<T> Waiting<T> {
    /// Lets `frame` wait; `false` if there is too much even without the output.
    pub(crate) fn keep(&mut self, frame: T, characters: usize, output: bool) -> bool {
        if output && self.missed {
            return true;
        }
        self.frames.push_back(Held {
            frame,
            characters,
            output,
        });
        self.characters += characters;
        if self.characters <= MAX_WAITING_CHARS {
            return true;
        }
        self.forget(|_, output| output);
        self.missed = true;
        self.characters <= MAX_WAITING_CHARS
    }

    /// Drops every frame that `which` says, by it and whether it is output.
    pub(crate) fn forget(&mut self, which: impl Fn(&T, bool) -> bool) {
        self.frames.retain(|held| !which(&held.frame, held.output));
        self.characters = self.frames.iter().map(|held| held.characters).sum();
    }

    /// The frame that has waited longest.
    pub(crate) fn take(&mut self) -> Option<T> {
        let held = self.frames.pop_front()?;
        self.characters -= held.characters;
        Some(held.frame)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub(crate) fn characters(&self) -> usize {
        self.characters
    }
}

/// What one browser is told once it is greeted.
#[derive(Debug, Default)]
pub(super) struct Backlog {
    pub(super) waiting: Waiting<Arc<Event>>,
    /// More was said than may wait, and none of it output.
    pub(super) too_much: bool,
}

impl Backlog {
    /// Holds `frame`, which is so many characters long as it is sent.
    pub(super) fn hold(&mut self, frame: &Arc<Event>, characters: usize) {
        let output = match kind(frame) {
            "snapshot" => {
                self.waiting.forget(|_, output| output);
                true
            }
            HIJACK_STATE => {
                self.waiting.forget(|held, _| kind(held) == HIJACK_STATE);
                false
            }
            kind => kind == "term",
        };
        self.too_much |= !self.waiting.keep(Arc::clone(frame), characters, output);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty() && !self.waiting.missed && !self.too_much
    }
}
