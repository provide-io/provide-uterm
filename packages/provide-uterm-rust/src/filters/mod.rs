// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Character-level input filters for BBS/telnet terminal sessions. Port of
//! `provide.uterm.filters` (Go package `filters`).
//!
//! These helpers consume and discard protocol-level byte sequences (telnet IAC
//! commands, ANSI escape sequences) from a reader, one byte at a time, so arrow
//! keys, function keys and telnet negotiation do not leak into command input.

use std::io::{self, Read};

/// Telnet "interpret as command" (RFC 854).
pub const IAC: u8 = 255;
/// Telnet WILL.
pub const WILL: u8 = 251;
/// Telnet WONT.
pub const WONT: u8 = 252;
/// Telnet DO.
pub const DO: u8 = 253;
/// Telnet DONT.
pub const DONT: u8 = 254;
/// Telnet sub-negotiation begin.
pub const SB: u8 = 250;
/// Telnet sub-negotiation end.
pub const SE: u8 = 240;
/// The ANSI escape byte.
pub const ESC: u8 = 0x1B;

/// Longest sub-negotiation or CSI sequence consumed before giving up, so a
/// peer that never terminates one cannot hold the consumer indefinitely.
pub const MAX_SEQUENCE_BYTES: usize = 64 * 1024;

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "control sequence too long")
}

/// One byte, `None` at end of input (Python's empty-read early return).
fn read_byte<R: Read + ?Sized>(reader: &mut R) -> io::Result<Option<u8>> {
    let mut buf = [0u8; 1];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(buf[0])),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
}

/// Consume and discard a telnet IAC command sequence. Call it after the IAC
/// byte (0xFF) has been read. Handles two-byte commands (WILL/WONT/DO/DONT +
/// option), sub-negotiation (`SB ... IAC SE`) and escaped `IAC IAC`.
///
/// # Errors
/// Any read error other than end of input, or `InvalidData` past
/// [`MAX_SEQUENCE_BYTES`].
pub fn consume_iac<R: Read + ?Sized>(reader: &mut R) -> io::Result<()> {
    match read_byte(reader)? {
        Some(WILL | WONT | DO | DONT) => {
            read_byte(reader)?; // option byte
        }
        Some(SB) => {
            for _ in 0..MAX_SEQUENCE_BYTES {
                match read_byte(reader)? {
                    None => return Ok(()),
                    Some(IAC) if matches!(read_byte(reader)?, None | Some(SE)) => return Ok(()),
                    Some(_) => {}
                }
            }
            return Err(too_long());
        }
        // End of input, IAC IAC or other: nothing more to consume.
        _ => {}
    }
    Ok(())
}

/// Consume and discard an ANSI escape sequence. Call it after the ESC byte
/// (0x1B) has been read. Handles CSI (`ESC [ ... final`), SS3 (`ESC O key`) and
/// two-character `ESC letter` combos.
///
/// # Errors
/// Any read error other than end of input, or `InvalidData` past
/// [`MAX_SEQUENCE_BYTES`].
pub fn consume_escape<R: Read + ?Sized>(reader: &mut R) -> io::Result<()> {
    match read_byte(reader)? {
        Some(b'[') => {
            for _ in 0..MAX_SEQUENCE_BYTES {
                match read_byte(reader)? {
                    None | Some(0x40..=0x7E) => return Ok(()), // final byte
                    Some(_) => {}
                }
            }
            return Err(too_long());
        }
        Some(b'O') => {
            read_byte(reader)?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Consumer = fn(&mut &[u8]) -> io::Result<()>;

    fn rest(consume: Consumer, mut input: &[u8]) -> Vec<u8> {
        consume(&mut input).expect("consume");
        input.to_vec()
    }

    struct FailReader;

    impl Read for FailReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("boom"))
        }
    }

    struct Interrupting(bool);

    impl Read for Interrupting {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, false) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            buf[0] = b'a';
            Ok(1)
        }
    }

    #[test]
    fn iac_two_byte_commands() {
        for cmd in [WILL, WONT, DO, DONT] {
            assert_eq!(
                rest(|r| consume_iac(r), &[cmd, 0x18, b'k']),
                b"k",
                "{cmd:#x}"
            );
        }
    }

    #[test]
    fn iac_subnegotiation() {
        let input = [SB, 0x18, 0x00, b'V', b'T', IAC, SE, b'z'];
        assert_eq!(rest(|r| consume_iac(r), &input), b"z");
        let input = [SB, IAC, 0x00, 0x01, IAC, SE, b'q'];
        assert_eq!(rest(|r| consume_iac(r), &input), b"q");
    }

    #[test]
    fn iac_escaped_and_eof() {
        assert_eq!(rest(|r| consume_iac(r), &[IAC, b'd']), b"d");
        for input in [&[][..], &[WILL], &[SB], &[SB, IAC]] {
            assert_eq!(rest(|r| consume_iac(r), input).len(), 0);
        }
    }

    #[test]
    fn escape_sequences() {
        assert_eq!(rest(|r| consume_escape(r), b"[1;31mHello"), b"Hello");
        assert_eq!(rest(|r| consume_escape(r), b"[Ax"), b"x");
        assert_eq!(rest(|r| consume_escape(r), b"[@x"), b"x");
        assert_eq!(rest(|r| consume_escape(r), b"[3~x"), b"x");
        assert_eq!(rest(|r| consume_escape(r), b"OPq"), b"q");
        assert_eq!(rest(|r| consume_escape(r), b"af"), b"f");
        for input in [&b""[..], b"[", b"[;", b"O"] {
            assert_eq!(rest(|r| consume_escape(r), input).len(), 0);
        }
    }

    #[test]
    fn endless_sequences_are_refused() {
        let mut csi = io::Read::chain(&b"["[..], io::repeat(b';'));
        let err = consume_escape(&mut csi).expect_err("endless CSI");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let mut sb = io::Read::chain(&[SB][..], io::repeat(0));
        let err = consume_iac(&mut sb).expect_err("endless SB");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn errors_propagate_and_interrupts_retry() {
        assert!(consume_iac(&mut FailReader).is_err());
        assert!(consume_escape(&mut FailReader).is_err());
        assert_eq!(
            read_byte(&mut Interrupting(true)).expect("retry"),
            Some(b'a')
        );
    }
}
