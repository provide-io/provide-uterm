// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The worker terminates terminal queries. Viewers only see rendering commands.
use super::{Screen, TerminalEmulator};
use crate::vt::DECOM;
use std::fmt::Write;

#[derive(Default)]
enum State {
    #[default]
    Text,
    Escape,
    String(bool),
    OscEscape,
    Csi(String),
    Discard,
}

#[derive(Default)]
pub(super) struct Protocol {
    state: State,
    primary: Option<Screen>,
    keys: Keys,
    modify: u8,
    focus: bool,
    pub(super) colors: [Option<[u8; 3]>; 2],
    osc: String,
}

#[derive(Default)]
struct Keys {
    flags: u8,
    stack: Vec<u8>,
}

impl Keys {
    fn change(&mut self, command: u8, params: &str) -> Option<String> {
        let (value, mode) = params.split_once(';').unwrap_or((params, "1"));
        if command == b'<' {
            let n = if value.is_empty() {
                1
            } else {
                value.parse::<usize>().ok()?.max(1)
            };
            for _ in 0..n.min(17) {
                self.flags = self.stack.pop().unwrap_or_default();
            }
        } else {
            let bits = if value.is_empty() {
                0
            } else {
                value.parse::<u8>().ok()? & 31
            };
            if command == b'>' {
                if self.stack.len() == 16 {
                    self.stack.remove(0);
                }
                self.stack.push(self.flags);
            }
            self.flags = match mode {
                "1" => bits,
                "2" => self.flags | bits,
                "3" => self.flags & !bits,
                _ => return None,
            };
        }
        Some(format!("\x1b[={}u", self.flags))
    }
}

impl Protocol {
    pub(super) fn repaint(&self, out: &mut String) {
        if self.focus {
            out.push_str("\x1b[?1004h");
        }
        let _ = write!(out, "\x1b[={}u\x1b[>4;{}m", self.keys.flags, self.modify);
    }

    pub(super) fn resize(&mut self, rows: i64, cols: i64) {
        if let Some(screen) = &mut self.primary {
            screen.resize(rows, cols);
        }
    }

    fn finish_osc(&self, replies: &mut String) {
        let slot = match self.osc.as_str() {
            "10;?" => 0,
            "11;?" => 1,
            _ => return,
        };
        if let Some([r, g, b]) = self.colors[slot] {
            let _ = write!(
                replies,
                "\x1b]{};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\",
                slot + 10
            );
        }
    }

    fn report(term: &TerminalEmulator, query: &str, replies: &mut String) {
        match query {
            "c" | "0c" => replies.push_str("\x1b[?1;0c"),
            "5n" => replies.push_str("\x1b[0n"),
            "6n" | "?6n" => {
                let screen = &term.screen;
                let cursor = screen.cursor();
                let x = (cursor.x + 1).min(screen.columns());
                let mut y = cursor.y + 1;
                if screen.has_mode(DECOM) {
                    y -= screen.margins().map_or(0, |m| m.top);
                }
                let prefix = if query.starts_with('?') { "?" } else { "" };
                let _ = write!(replies, "\x1b[{prefix}{y};{x}R");
            }
            _ => {}
        }
    }

    fn csi(
        &mut self,
        term: &mut TerminalEmulator,
        seq: &str,
        out: &mut String,
        answers: &mut String,
    ) {
        let (args, op) = seq.split_at(seq.len() - 1);
        if matches!(op, "c" | "n") {
            Self::report(term, seq, answers);
            return;
        }
        if op == "u" && args.starts_with(['<', '>', '=']) {
            if let Some(set) = self.keys.change(args.as_bytes()[0], args.split_at(1).1) {
                out.push_str(&set);
            }
            return;
        }
        if op == "m" && args.starts_with(">4") {
            if let Some(level) = match args {
                ">4" | ">4;0" => Some(0),
                ">4;1" => Some(1),
                ">4;2" => Some(2),
                _ => None,
            } {
                self.modify = level;
                let _ = write!(out, "\x1b[>4;{level}m");
            }
            return;
        }
        if seq == "?u" {
            let _ = write!(answers, "\x1b[?{}u", self.keys.flags);
            return;
        }
        if let Some(num) = seq
            .strip_prefix('?')
            .and_then(|s| s.strip_suffix("$p"))
            .and_then(|s| s.parse::<u16>().ok())
        {
            let status = match num {
                1004 => {
                    if self.focus {
                        1
                    } else {
                        2
                    }
                }
                1 | 5 | 6 | 7 | 25 | 47 | 1000 | 1002 | 1003 | 1005 | 1006 | 1015 | 1047 | 1049
                | 2004 => {
                    if term.screen.has_mode(i64::from(num) << 5) {
                        1
                    } else {
                        2
                    }
                }
                _ => 0,
            };
            let _ = write!(answers, "\x1b[?{num};{status}$y");
            return;
        }
        if op == "m"
            && args
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b';' | b':'))
        {
            if let Some(normalized) = normalized_sgr(args) {
                term.feed(&format!("\x1b[{normalized}m"));
                let _ = write!(out, "\x1b[{args}m");
            }
            return;
        }
        let private = args.strip_prefix('?');
        let params = private.unwrap_or(args);
        if !params.bytes().all(|b| b.is_ascii_digit() || b == b';') {
            return;
        }
        if private.is_some() {
            if !matches!(op, "h" | "l") {
                return;
            }
            let set = op == "h";
            for mode in params.split(';') {
                match mode {
                    "1004" => self.focus = set,
                    "47" | "1047" | "1049" => {
                        if set && self.primary.is_none() {
                            let mut alt = Screen::new(term.cols.into(), term.rows.into());
                            alt.keep_index = true;
                            self.primary = Some(std::mem::replace(&mut term.screen, alt));
                        } else if !set {
                            if let Some(screen) = self.primary.take() {
                                term.screen = screen;
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else if !matches!(
            op,
            "@" | "A"
                | "B"
                | "C"
                | "D"
                | "E"
                | "F"
                | "G"
                | "H"
                | "I"
                | "J"
                | "K"
                | "L"
                | "M"
                | "P"
                | "S"
                | "T"
                | "X"
                | "Z"
                | "`"
                | "a"
                | "d"
                | "e"
                | "f"
                | "g"
                | "h"
                | "l"
                | "m"
                | "r"
                | "s"
                | "u"
        ) {
            return;
        }
        let cmd = format!("\x1b[{seq}");
        term.feed(&cmd);
        out.push_str(&cmd);
    }

    pub(super) fn consume(&mut self, term: &mut TerminalEmulator, text: &str) -> (String, String) {
        term.screen.keep_index = true;
        let mut out = String::with_capacity(text.len());
        let mut answers = String::new();
        let mut plain = String::new();
        for c in text.chars() {
            if matches!(self.state, State::OscEscape) {
                self.state = State::Escape;
                if c == '\\' {
                    self.finish_osc(&mut answers);
                    self.state = State::Text;
                    continue;
                }
            }
            if matches!(self.state, State::String(true)) && c == '\x1b' {
                self.state = State::OscEscape;
                continue;
            }
            if matches!(c, '\x18' | '\x1a' | '\x1b') {
                if !plain.is_empty() {
                    term.feed(&plain);
                    out.push_str(&plain);
                    plain.clear();
                }
                self.state = if c == '\x1b' {
                    State::Escape
                } else {
                    State::Text
                };
                continue;
            }
            self.state = match std::mem::take(&mut self.state) {
                State::Text => {
                    plain.push(c);
                    State::Text
                }
                State::Escape => match c {
                    '[' => State::Csi(String::new()),
                    '_' | 'P' | '^' | 'X' | ']' => {
                        self.osc.clear();
                        State::String(c == ']')
                    }
                    '\\' | 'Z' => State::Text,
                    _ => {
                        if c == 'c' {
                            *self = Self {
                                colors: self.colors,
                                ..Self::default()
                            };
                        }
                        plain.push('\x1b');
                        plain.push(c);
                        State::Text
                    }
                },
                State::String(osc) => {
                    if osc && c == '\x07' {
                        self.finish_osc(&mut answers);
                        State::Text
                    } else {
                        if osc && self.osc.len() < 5 {
                            self.osc.push(c);
                        }
                        State::String(osc)
                    }
                }
                State::Csi(mut seq) if ('@'..='~').contains(&c) => {
                    seq.push(c);
                    self.csi(term, &seq, &mut out, &mut answers);
                    State::Text
                }
                State::Csi(mut seq) if seq.len() < 256 && (' '..='?').contains(&c) => {
                    seq.push(c);
                    State::Csi(seq)
                }
                State::Discard if ('@'..='~').contains(&c) => State::Text,
                _ => State::Discard,
            };
        }
        if !plain.is_empty() {
            term.feed(&plain);
            out.push_str(&plain);
        }
        (out, answers)
    }
}

// Parse subparameters atomically so palette and RGB operands never become flags.
fn normalized_sgr(args: &str) -> Option<String> {
    let mut result = Vec::new();
    let mut parts = args.split(';');
    while let Some(group) = parts.next() {
        let sub: Vec<_> = group.split(':').collect();
        match sub.as_slice() {
            ["4", "0"] => result.push("24"),
            ["4", "1" | "2" | "3" | "4" | "5"] => result.push("4"),
            [op @ ("38" | "48"), "5", idx] => result.extend([*op, "5", *idx]),
            [op @ ("38" | "48"), "2", r, g, b] | [op @ ("38" | "48"), "2", "", r, g, b] => {
                result.extend([*op, "2", *r, *g, *b]);
            }
            [op @ ("38" | "48")] => {
                let kind = parts.next()?;
                let count = match kind {
                    "2" => 3,
                    "5" => 1,
                    _ => return None,
                };
                result.extend([*op, kind]);
                for _ in 0..count {
                    result.push(parts.next()?);
                }
            }
            ["58"] => {
                let count = match parts.next()? {
                    "5" => 1,
                    "2" => 3,
                    _ => return None,
                };
                for _ in 0..count {
                    parts.next()?;
                }
            }
            ["59"] => {}
            [value] => result.push(*value),
            _ => {}
        }
    }
    (!result.is_empty()).then(|| result.join(";"))
}
