// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Colored text as structured segments, for clients that render spans rather
//! than a character grid.

use std::mem;

use crate::ansi::normalize_colors;

/// The color names a segment may carry, in SGR code order.
pub const SEGMENT_COLOR_NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

/// A run of text sharing one foreground color and bold flag.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    /// The text.
    pub text: String,
    /// One of [`SEGMENT_COLOR_NAMES`], or `None` for the default color. A
    /// client maps the name onto its own theme.
    pub color: Option<&'static str>,
    /// Bold. The bright colors are their base color in bold.
    pub bold: bool,
}

/// The name of the color `code` selects, counting from `base`.
fn color_name(code: u32, base: u32) -> Option<&'static str> {
    let index = usize::try_from(code.checked_sub(base)?).ok()?;
    SEGMENT_COLOR_NAMES.get(index).copied()
}

/// Folds one SGR parameter list into the running color and bold flag.
fn apply_sgr(params: &str, color: &mut Option<&'static str>, bold: &mut bool) {
    let mut codes = params
        .split(';')
        // An empty parameter is 0; one too large to hold selects nothing.
        .map(|p| if p.is_empty() { Ok(0) } else { p.parse() }.unwrap_or(u32::MAX))
        .peekable();
    while let Some(code) = codes.next() {
        match code {
            0 => (*color, *bold) = (None, false),
            1 => *bold = true,
            22 => *bold = false,
            39 => *color = None,
            30..=37 => *color = color_name(code, 30),
            90..=97 => (*color, *bold) = (color_name(code, 90), true),
            // Extended color: skip its operands (5;n or 2;r;g;b) so they are
            // not read as further codes.
            38 | 48 => {
                let operands = match codes.peek() {
                    Some(5) => 2,
                    Some(2) => 4,
                    _ => 0,
                };
                codes.by_ref().take(operands).for_each(drop);
            }
            _ => {}
        }
    }
}

/// What an escape character starts.
enum Escape<'a> {
    /// `ESC [ <params> m`.
    Sgr(&'a str),
    /// Any other sequence, dropped.
    Other,
}

/// The escape at the start of `text`, which begins with ESC, and its length.
///
/// Anything that is not a CSI sequence is ESC and one character, except that a
/// newline survives as text.
fn take_escape(text: &str) -> (Escape<'_>, usize) {
    let run = |from: usize, accept: fn(&u8) -> bool| {
        let rest = text.as_bytes().get(from..).unwrap_or_default();
        from + rest.iter().take_while(|b| accept(b)).count()
    };
    if text.as_bytes().get(1) == Some(&b'[') {
        let end = run(2, |b| matches!(b, b'0'..=b'9' | b';'));
        if text.as_bytes().get(end) == Some(&b'm') {
            return (Escape::Sgr(text.get(2..end).unwrap_or_default()), end + 1);
        }
        let end = run(2, |b| matches!(b, b'0'..=b'9' | b';' | b'?'));
        let end = run(end, |b| matches!(b, b' '..=b'/'));
        if matches!(text.as_bytes().get(end), Some(b'@'..=b'~')) {
            return (Escape::Other, end + 1);
        }
    }
    let next = text.chars().nth(1).filter(|&c| c != '\n');
    (Escape::Other, 1 + next.map_or(0, char::len_utf8))
}

/// Parses ANSI-colored text into segments.
///
/// SGR color, bold and reset are recognized; other escapes (cursor moves,
/// clears) are dropped. Adjacent runs of one style are merged and empty runs
/// skipped.
#[must_use]
pub fn ansi_to_segments(text: &str) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    let (mut color, mut bold) = (None, false);
    let mut run = String::new();
    let mut flush = |run: &mut String, color, bold| match segments.last_mut() {
        _ if run.is_empty() => {}
        Some(last) if last.color == color && last.bold == bold => {
            last.text.push_str(run);
            run.clear();
        }
        _ => segments.push(Segment {
            text: mem::take(run),
            color,
            bold,
        }),
    };

    let mut rest = text;
    while let Some((plain, escape)) = rest.find('\x1b').and_then(|at| rest.split_at_checked(at)) {
        run.push_str(plain);
        let (kind, len) = take_escape(escape);
        if let Escape::Sgr(params) = kind {
            flush(&mut run, color, bold);
            apply_sgr(params, &mut color, &mut bold);
        }
        rest = escape.get(len..).unwrap_or_default();
    }
    run.push_str(rest);
    flush(&mut run, color, bold);
    segments
}

/// Renders dialect-token text (`{+g}...{-x}` and the like) into segments.
///
/// This is [`ansi_to_segments`] over [`normalize_colors`], so the segment
/// colors are those of the ANSI a terminal renders.
#[must_use]
pub fn tokens_to_segments(text: &str) -> Vec<Segment> {
    ansi_to_segments(&normalize_colors(text))
}
