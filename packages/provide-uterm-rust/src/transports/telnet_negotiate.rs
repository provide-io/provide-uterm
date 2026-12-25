// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Telnet option negotiation: which option commands this client answers, and
//! with what. Pure state, no I/O.

use super::telnet_parse::{
    escape_iac, TelnetCommand, TelnetEvent, TELNET_BINARY, TELNET_ECHO, TELNET_IAC, TELNET_NAWS,
    TELNET_SB, TELNET_SE, TELNET_SGA, TELNET_TTYPE,
};

/// TTYPE sub-command carrying the terminal type.
const TTYPE_IS: u8 = 0;
/// TTYPE sub-command asking for it.
const TTYPE_SEND: u8 = 1;

/// A set of option bytes.
#[derive(Clone, Copy, Debug, Default)]
struct OptionSet([u128; 2]);

impl OptionSet {
    /// Adds `option`; whether it was new.
    fn insert(&mut self, option: u8) -> bool {
        let bit = 1u128 << (option & 0x7f);
        let [low, high] = &mut self.0;
        let half = if option < 0x80 { low } else { high };
        let new = *half & bit == 0;
        *half |= bit;
        new
    }
}

/// The client's side of telnet option negotiation.
///
/// Each command is sent at most once per option, and a command received for an
/// option counts as sent: that is what stops two polite implementations
/// negotiating at each other forever.
#[derive(Clone, Debug)]
pub struct TelnetNegotiator {
    cols: u16,
    rows: u16,
    term: String,
    will: OptionSet,
    wont: OptionSet,
    r#do: OptionSet,
    dont: OptionSet,
}

impl TelnetNegotiator {
    /// A negotiator reporting the given window size and terminal type.
    #[must_use]
    pub fn new(cols: u16, rows: u16, term: &str) -> Self {
        Self {
            cols,
            rows,
            term: term.to_owned(),
            will: OptionSet::default(),
            wont: OptionSet::default(),
            r#do: OptionSet::default(),
            dont: OptionSet::default(),
        }
    }

    /// Appends the opening offer: `WILL BINARY`, `WILL SGA`.
    pub fn open(&mut self, out: &mut Vec<u8>) {
        self.command(TelnetCommand::Will, TELNET_BINARY, out);
        self.command(TelnetCommand::Will, TELNET_SGA, out);
    }

    /// Appends the answer to one event, if it has one.
    pub fn answer(&mut self, event: &TelnetEvent, out: &mut Vec<u8>) {
        match event {
            TelnetEvent::Negotiate { command, option } => {
                self.set(*command).insert(*option);
                self.answer_command(*command, *option, out);
            }
            TelnetEvent::Subnegotiation(payload) => {
                if let [TELNET_TTYPE, TTYPE_SEND, ..] = payload.as_slice() {
                    self.terminal_type(out);
                }
            }
        }
    }

    /// Records a new window size and appends the NAWS report of it.
    pub fn resize(&mut self, cols: u16, rows: u16, out: &mut Vec<u8>) {
        self.cols = cols;
        self.rows = rows;
        self.window_size(out);
    }

    fn answer_command(&mut self, command: TelnetCommand, option: u8, out: &mut Vec<u8>) {
        match (command, option) {
            (TelnetCommand::Do, TELNET_BINARY | TELNET_SGA) => {
                self.command(TelnetCommand::Will, option, out);
            }
            (TelnetCommand::Do, TELNET_NAWS) => {
                self.command(TelnetCommand::Will, option, out);
                self.window_size(out);
            }
            (TelnetCommand::Do, TELNET_TTYPE) => {
                self.command(TelnetCommand::Will, option, out);
                self.terminal_type(out);
            }
            (TelnetCommand::Do | TelnetCommand::Dont, _) => {
                self.command(TelnetCommand::Wont, option, out);
            }
            (TelnetCommand::Will, TELNET_ECHO | TELNET_SGA | TELNET_BINARY) => {
                self.command(TelnetCommand::Do, option, out);
            }
            (TelnetCommand::Will | TelnetCommand::Wont, _) => {
                self.command(TelnetCommand::Dont, option, out);
            }
        }
    }

    fn set(&mut self, command: TelnetCommand) -> &mut OptionSet {
        match command {
            TelnetCommand::Will => &mut self.will,
            TelnetCommand::Wont => &mut self.wont,
            TelnetCommand::Do => &mut self.r#do,
            TelnetCommand::Dont => &mut self.dont,
        }
    }

    fn command(&mut self, command: TelnetCommand, option: u8, out: &mut Vec<u8>) {
        if self.set(command).insert(option) {
            out.extend_from_slice(&command.sequence(option));
        }
    }

    fn window_size(&self, out: &mut Vec<u8>) {
        let [cols_high, cols_low] = self.cols.to_be_bytes();
        let [rows_high, rows_low] = self.rows.to_be_bytes();
        subnegotiation(
            &[TELNET_NAWS, cols_high, cols_low, rows_high, rows_low],
            out,
        );
    }

    fn terminal_type(&self, out: &mut Vec<u8>) {
        let mut payload = vec![TELNET_TTYPE, TTYPE_IS];
        payload.extend_from_slice(self.term.as_bytes());
        subnegotiation(&payload, out);
    }
}

/// Appends `IAC SB <escaped payload> IAC SE`.
fn subnegotiation(payload: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&[TELNET_IAC, TELNET_SB]);
    out.extend_from_slice(&escape_iac(payload));
    out.extend_from_slice(&[TELNET_IAC, TELNET_SE]);
}
