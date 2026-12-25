// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! RFC 854/855 framing: constants, sequence builders and the stream parser.

/// Interpret-As-Command.
pub const TELNET_IAC: u8 = 255;
/// Refuses: the peer must not perform an option.
pub const TELNET_DONT: u8 = 254;
/// Requests that the peer perform an option.
pub const TELNET_DO: u8 = 253;
/// Refuses to perform an option.
pub const TELNET_WONT: u8 = 252;
/// Offers to perform an option.
pub const TELNET_WILL: u8 = 251;
/// Begins a subnegotiation.
pub const TELNET_SB: u8 = 250;
/// Ends a subnegotiation.
pub const TELNET_SE: u8 = 240;
/// BINARY transmission option.
pub const TELNET_BINARY: u8 = 0;
/// ECHO option.
pub const TELNET_ECHO: u8 = 1;
/// Suppress-Go-Ahead option.
pub const TELNET_SGA: u8 = 3;
/// Terminal-Type option.
pub const TELNET_TTYPE: u8 = 24;
/// Negotiate-About-Window-Size option.
pub const TELNET_NAWS: u8 = 31;

/// The four option-negotiation commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TelnetCommand {
    /// `WILL`
    Will,
    /// `WONT`
    Wont,
    /// `DO`
    Do,
    /// `DONT`
    Dont,
}

impl TelnetCommand {
    /// The command's wire byte.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        match self {
            Self::Will => TELNET_WILL,
            Self::Wont => TELNET_WONT,
            Self::Do => TELNET_DO,
            Self::Dont => TELNET_DONT,
        }
    }

    /// The command for a wire byte, or `None` for any other byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            TELNET_WILL => Some(Self::Will),
            TELNET_WONT => Some(Self::Wont),
            TELNET_DO => Some(Self::Do),
            TELNET_DONT => Some(Self::Dont),
            _ => None,
        }
    }

    /// `IAC <command> <option>`.
    #[must_use]
    pub const fn sequence(self, option: u8) -> [u8; 3] {
        [TELNET_IAC, self.as_byte(), option]
    }
}

/// `IAC WILL <option>`.
#[must_use]
pub const fn build_will(option: u8) -> [u8; 3] {
    TelnetCommand::Will.sequence(option)
}

/// `IAC WONT <option>`.
#[must_use]
pub const fn build_wont(option: u8) -> [u8; 3] {
    TelnetCommand::Wont.sequence(option)
}

/// `IAC DO <option>`.
#[must_use]
pub const fn build_do(option: u8) -> [u8; 3] {
    TelnetCommand::Do.sequence(option)
}

/// `IAC DONT <option>`.
#[must_use]
pub const fn build_dont(option: u8) -> [u8; 3] {
    TelnetCommand::Dont.sequence(option)
}

/// Doubles every 0xFF byte, so application data cannot be read as a command.
#[must_use]
pub fn escape_iac(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().saturating_add(4));
    for &byte in data {
        out.push(byte);
        if byte == TELNET_IAC {
            out.push(TELNET_IAC);
        }
    }
    out
}

/// Prepares application data for the wire: DEL becomes BS (xterm.js sends DEL
/// for Backspace, most BBS and telnet servers expect BS), then
/// [`escape_iac`].
pub(super) fn escape_outgoing(data: &[u8]) -> Vec<u8> {
    let mut out = escape_iac(data);
    for byte in &mut out {
        if *byte == 0x7f {
            *byte = 0x08;
        }
    }
    out
}

/// A control event found in the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TelnetEvent {
    /// `IAC <command> <option>`.
    Negotiate {
        /// The command.
        command: TelnetCommand,
        /// The option it concerns.
        option: u8,
    },
    /// The bytes between `IAC SB` and `IAC SE`, the option byte first.
    Subnegotiation(Vec<u8>),
}

/// What [`parse_telnet_buffer`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedTelnet {
    /// Application bytes, with telnet framing removed.
    pub payload: Vec<u8>,
    /// Control events, in stream order.
    pub events: Vec<TelnetEvent>,
    /// Bytes consumed. The rest is an incomplete sequence: keep it and parse
    /// it again once more bytes have arrived.
    pub consumed: usize,
}

/// Parses the complete telnet sequences in `buf`. A trailing incomplete
/// sequence is left unconsumed unless `last` is set (the stream has ended),
/// in which case it is emitted as literal data.
///
/// As in the reference, a subnegotiation ends at the first `IAC SE` pair even
/// when that IAC is the second half of a doubled one, and its payload is
/// returned without undoubling.
#[must_use]
pub fn parse_telnet_buffer(buf: &[u8], last: bool) -> ParsedTelnet {
    let mut out = ParsedTelnet {
        payload: Vec::with_capacity(buf.len()),
        ..ParsedTelnet::default()
    };
    let mut rest = buf;
    loop {
        let plain = rest
            .iter()
            .position(|&b| b == TELNET_IAC)
            .unwrap_or(rest.len());
        let (data, tail) = rest.split_at(plain);
        out.payload.extend_from_slice(data);
        rest = tail;

        let next = match rest {
            [] => break,
            [_, TELNET_IAC, after @ ..] => {
                out.payload.push(TELNET_IAC);
                Some(after)
            }
            [_, TELNET_SB, body @ ..] => split_subnegotiation(body).map(|(payload, after)| {
                out.events
                    .push(TelnetEvent::Subnegotiation(payload.to_vec()));
                after
            }),
            [_, command, after @ ..] => match (TelnetCommand::from_byte(*command), after) {
                (Some(command), [option, after @ ..]) => {
                    out.events.push(TelnetEvent::Negotiate {
                        command,
                        option: *option,
                    });
                    Some(after)
                }
                (Some(_), []) => None,
                // A two-byte command this client has no use for.
                (None, after) => Some(after),
            },
            [_] => None,
        };
        let Some(after) = next else {
            if last {
                out.payload.extend_from_slice(rest);
                rest = &[];
            }
            break;
        };
        rest = after;
    }
    out.consumed = buf.len() - rest.len();
    out
}

/// Splits a subnegotiation body at its `IAC SE`, or `None` if it has not
/// arrived yet.
fn split_subnegotiation(body: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = find_iac_se(body)?;
    let (payload, tail) = body.split_at(end);
    Some((payload, tail.get(2..).unwrap_or_default()))
}

/// The index of the first `IAC SE` pair.
fn find_iac_se(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|w| w == [TELNET_IAC, TELNET_SE])
}

/// Whether `buf` opens with a subnegotiation that is still unterminated,
/// given that its first `scanned` bytes held no `IAC SE` before. Lets a
/// transport skip re-parsing a long one from the start on every read.
pub(super) fn awaits_subnegotiation_end(buf: &[u8], scanned: usize) -> bool {
    matches!(buf, [TELNET_IAC, TELNET_SB, ..])
        && buf
            .get(scanned.saturating_sub(1).max(2)..)
            .is_none_or(|fresh| find_iac_se(fresh).is_none())
}

#[cfg(test)]
#[path = "tests/telnet_parse.rs"]
mod tests;
