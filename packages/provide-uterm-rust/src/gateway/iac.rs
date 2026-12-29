// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The telnet side of a client connection: option negotiation, and the removal
//! of everything that is telnet rather than input.

use std::collections::BTreeMap;

use crate::colors::ColorMode;
use crate::pycompat::strip;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const IP: u8 = 244;
const BREAK: u8 = 243;
const SE: u8 = 240;
const EOF: u8 = 236;

/// RFC 1091.
const OPT_TTYPE: u8 = 24;
/// RFC 1572.
const OPT_NEW_ENVIRON: u8 = 39;

const SUB_IS: u8 = 0;
const SUB_SEND: u8 = 1;
const ENV_VAR: u8 = 0;
const ENV_VALUE: u8 = 1;
const ENV_ESC: u8 = 2;
const ENV_USERVAR: u8 = 3;

const CTRL_C: u8 = 0x03;
const CTRL_D: u8 = 0x04;

/// Bound on one subnegotiation. Real TTYPE and NEW-ENVIRON payloads are tiny;
/// a longer one is swallowed up to its `IAC SE` and ignored.
pub const MAX_SUBNEGOTIATION_BYTES: usize = 4096;

/// The palette a terminal supports, from its `TERM` and environment.
///
/// `COLORTERM` wins over the name's suffix, which wins over the list of legacy
/// names; `None` when nothing applies. Case and surrounding blanks are ignored,
/// and an empty `term` falls back to `env["TERM"]`.
#[must_use]
pub fn derive_colormode(term: &str, env: &BTreeMap<String, String>) -> Option<ColorMode> {
    let var = |name: &str| env.get(name).map_or("", String::as_str);
    let colorterm = strip(var("COLORTERM")).to_lowercase();
    if matches!(colorterm.as_str(), "truecolor" | "24bit") {
        return Some(ColorMode::Passthrough);
    }
    let term = if term.is_empty() { var("TERM") } else { term };
    let term = strip(term).to_lowercase();
    if term.ends_with("-direct") || term.ends_with("-truecolor") {
        return Some(ColorMode::Passthrough);
    }
    if term.ends_with("-256color") {
        return Some(ColorMode::Mode256);
    }
    match term.as_str() {
        "xterm" | "vt100" | "vt102" | "vt220" | "ansi" | "linux" | "dumb" => {
            Some(ColorMode::Mode16)
        }
        _ => None,
    }
}

/// What one [`IacNegotiator::feed`] produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IacOutput {
    /// Bytes to send back to the client.
    pub reply: Vec<u8>,
    /// The client's input with every telnet sequence removed.
    pub cleaned: Vec<u8>,
}

/// Where the parser is between two bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    /// After IAC.
    Command,
    /// After IAC and this verb.
    Option(u8),
    /// After IAC SB.
    SubnegotiationOption,
    Subnegotiation(u8),
    /// After an IAC inside a subnegotiation.
    SubnegotiationIac(u8),
}

/// Negotiates `TERM` and the environment with one telnet client, and cleans its
/// input.
///
/// How the input is split into reads makes no difference to the result.
#[derive(Debug, Clone)]
pub struct IacNegotiator {
    state: State,
    subnegotiation: Vec<u8>,
    overflow: bool,
    /// Whether an offered option is followed up; off when only cleaning.
    asks: bool,
    started: bool,
    term: String,
    env: BTreeMap<String, String>,
    term_received: bool,
    env_received: bool,
}

impl Default for IacNegotiator {
    fn default() -> Self {
        Self::new()
    }
}

impl IacNegotiator {
    /// A negotiator for one connection.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Data,
            subnegotiation: Vec::new(),
            overflow: false,
            asks: true,
            started: false,
            term: String::new(),
            env: BTreeMap::new(),
            term_received: false,
            env_received: false,
        }
    }

    /// Only cleans the input; never replies.
    #[must_use]
    pub fn passive() -> Self {
        Self {
            asks: false,
            ..Self::new()
        }
    }

    /// The opening requests, `IAC DO TTYPE` and `IAC DO NEW-ENVIRON`.
    pub fn start_bytes(&mut self) -> Vec<u8> {
        self.started = true;
        vec![IAC, DO, OPT_TTYPE, IAC, DO, OPT_NEW_ENVIRON]
    }

    /// Consumes bytes from the client.
    pub fn feed(&mut self, data: &[u8]) -> IacOutput {
        let mut out = IacOutput::default();
        for &byte in data {
            self.state = self.step(byte, &mut out);
        }
        out
    }

    fn step(&mut self, byte: u8, out: &mut IacOutput) -> State {
        match self.state {
            State::Data if byte == IAC => return State::Command,
            State::Data => out.cleaned.push(byte),
            State::Command => match byte {
                IAC => out.cleaned.push(IAC),
                SB => return State::SubnegotiationOption,
                WILL | WONT | DO | DONT => return State::Option(byte),
                IP | BREAK => out.cleaned.push(CTRL_C),
                EOF => out.cleaned.push(CTRL_D),
                _ => {}
            },
            State::Option(verb) => {
                if self.asks && verb == WILL && matches!(byte, OPT_TTYPE | OPT_NEW_ENVIRON) {
                    out.reply
                        .extend_from_slice(&[IAC, SB, byte, SUB_SEND, IAC, SE]);
                }
            }
            State::SubnegotiationOption => {
                self.subnegotiation.clear();
                self.overflow = false;
                return State::Subnegotiation(byte);
            }
            State::Subnegotiation(option) if byte == IAC => {
                return State::SubnegotiationIac(option);
            }
            State::Subnegotiation(_) => {
                self.collect(byte);
                return self.state;
            }
            State::SubnegotiationIac(option) => {
                if byte == SE {
                    self.finish_subnegotiation(option);
                } else {
                    self.collect(IAC);
                    if byte != IAC {
                        self.collect(byte);
                    }
                    return State::Subnegotiation(option);
                }
            }
        }
        State::Data
    }

    fn collect(&mut self, byte: u8) {
        if self.subnegotiation.len() < MAX_SUBNEGOTIATION_BYTES {
            self.subnegotiation.push(byte);
        } else {
            self.overflow = true;
        }
    }

    fn finish_subnegotiation(&mut self, option: u8) {
        let payload = std::mem::take(&mut self.subnegotiation);
        if self.overflow {
            return;
        }
        match option {
            OPT_TTYPE => {
                self.term = parse_ttype_is(&payload);
                self.term_received = true;
            }
            OPT_NEW_ENVIRON => {
                self.env = parse_new_environ_is(&payload);
                self.env_received = true;
            }
            _ => {}
        }
    }

    /// Whether every request sent has been answered.
    #[must_use]
    pub fn done(&self) -> bool {
        !self.started || (self.term_received && self.env_received)
    }

    /// The terminal type the client named, in lower case.
    #[must_use]
    pub fn term(&self) -> &str {
        &self.term
    }

    /// The environment the client sent.
    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// [`derive_colormode`] of what the client reported.
    #[must_use]
    pub fn derived_colormode(&self) -> Option<ColorMode> {
        derive_colormode(&self.term, &self.env)
    }
}

/// Removes telnet sequences from a complete input: interrupts become Ctrl-C and
/// EOF becomes Ctrl-D; a truncated sequence at the end is dropped.
#[must_use]
pub fn strip_iac(data: &[u8]) -> Vec<u8> {
    IacNegotiator::passive().feed(data).cleaned
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// The terminal name of a TTYPE `IS` payload; empty for any other payload.
fn parse_ttype_is(payload: &[u8]) -> String {
    match payload {
        [SUB_IS, name @ ..] => strip(&latin1(name)).to_lowercase(),
        _ => String::new(),
    }
}

/// The variables of a NEW-ENVIRON `IS` payload, up to the first malformed one.
fn parse_new_environ_is(payload: &[u8]) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    let [SUB_IS, rest @ ..] = payload else {
        return vars;
    };
    let mut rest = rest;
    while let [ENV_VAR | ENV_USERVAR, after @ ..] = rest {
        let (name, after) = take_until(after, &[ENV_VALUE, ENV_VAR, ENV_USERVAR]);
        let (value, after) = match after {
            [ENV_VALUE, after @ ..] => take_until(after, &[ENV_VAR, ENV_USERVAR]),
            _ => (Vec::new(), after),
        };
        let name = strip(&latin1(&name)).to_owned();
        if !name.is_empty() {
            vars.insert(name, latin1(&value));
        }
        rest = after;
    }
    vars
}

/// Unescapes bytes up to one of `stops`.
fn take_until<'a>(mut data: &'a [u8], stops: &[u8]) -> (Vec<u8>, &'a [u8]) {
    let mut taken = Vec::new();
    loop {
        match data {
            [] => break,
            [first, ..] if stops.contains(first) => break,
            [ENV_ESC, literal, after @ ..] | [literal, after @ ..] => {
                taken.push(*literal);
                data = after;
            }
        }
    }
    (taken, data)
}
