// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a shell showed so far, for whoever comes late.
//!
//! The shell does not know how large anybody's terminal is. So the output itself
//! is kept, as far as it can still be seen: written to an empty terminal it gives
//! the screen that the others have.

use super::output::CLEAR_SCREEN;

/// How many lines are kept: as many as the tallest terminal is expected to show.
pub(super) const KEPT_LINES: usize = 100;
/// The most that is kept, in characters. In a frame each takes six bytes at most,
/// and the hub takes no message of more than 1 MiB.
pub(super) const KEPT_CHARS: usize = 160 * 1024;

const HOME: &str = "\x1b[H";
const SEQUENCE: &str = "\x1b[";

/// The output since the screen was last empty, without what nobody can see any more.
#[derive(Default)]
pub(super) struct KeptScreen {
    text: String,
    /// Where the last output begins if it was a picture, and that without its colors.
    picture: Option<(usize, String)>,
}

impl KeptScreen {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Takes what was just shown.
    pub(super) fn add(&mut self, output: &str) {
        let cleared = output.rfind(CLEAR_SCREEN);
        if cleared.is_some() {
            self.text.clear();
        }
        let output = cleared.and_then(|at| output.get(at..)).unwrap_or(output);
        let shape = output.starts_with(HOME).then(|| without_colors(output));
        let begins_at = match (&self.picture, &shape) {
            // A moving picture: each frame covers the one before it.
            (Some((at, last)), Some(shape)) if last == shape => *at,
            _ => self.text.len(),
        };
        self.text.truncate(begins_at);
        self.text.push_str(output);
        let whole = self.text.len();
        let gone = whole - still_seen(&self.text).len();
        self.text.drain(..gone);
        self.picture = shape.filter(|_| gone == 0).map(|shape| (begins_at, shape));
    }
}

/// What follows the parameters of a sequence.
fn after_parameters(sequence: &str) -> &str {
    sequence.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';')
}

fn without_colors(text: &str) -> String {
    let mut parts = text.split(SEQUENCE);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        if let Some(rest) = after_parameters(part).strip_prefix('m') {
            out.push_str(rest);
        } else {
            out.push_str(SEQUENCE);
            out.push_str(part);
        }
    }
    out
}

/// What of `text` comes after the last place that the cursor was sent to; all of it
/// when there is none.
fn after_last_position(text: &str) -> &str {
    let mut sequences = text.rmatch_indices(SEQUENCE);
    let last = sequences.find_map(|(at, _)| {
        let sequence = text.get(at + SEQUENCE.len()..)?;
        after_parameters(sequence).strip_prefix(['H', 'f'])
    });
    last.unwrap_or(text)
}

/// `text` without the lines that scrolled away, and without the first of what is too
/// much.
fn still_seen(whole: &str) -> &str {
    let from = |character: usize| {
        let at = whole.char_indices().nth(character);
        at.and_then(|(at, _)| whole.get(at..)).unwrap_or_default()
    };
    let text = match whole.chars().count().saturating_sub(KEPT_CHARS) {
        0 => whole,
        too_many => {
            let line = from(too_many - 1).split_once('\n');
            line.map_or_else(|| from(too_many), |(_, line)| line)
        }
    };
    // Only from the last place that was gone to: what comes after it may lie over what
    // was before.
    let mut ends = after_last_position(text).rmatch_indices('\n');
    let scrolled = ends.nth(KEPT_LINES);
    let kept = scrolled.and_then(|(at, _)| after_last_position(text).get(at + 1..));
    kept.unwrap_or(text)
}
