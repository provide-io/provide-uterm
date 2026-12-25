// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

fn summary(error: &HandlerError) -> String {
    close_from_handler_error(error).summary()
}

fn io(kind: std::io::ErrorKind) -> HandlerError {
    HandlerError::Ssh(russh::Error::IO(kind.into()))
}

/// Go's `TestCloseFromSSHRead`: the stream ending is the peer closing, other
/// failures cannot say who did.
#[test]
fn a_lost_session_is_attributed() {
    use std::io::ErrorKind;
    assert_eq!(summary(&russh::Error::Disconnect.into()), "remote close");
    assert_eq!(summary(&russh::Error::HUP.into()), "remote close");
    assert_eq!(summary(&io(ErrorKind::UnexpectedEof)), "remote close");
    assert!(summary(&io(ErrorKind::ConnectionReset)).starts_with("remote close (ConnectionReset"));
    assert!(summary(&io(ErrorKind::BrokenPipe)).starts_with("unknown close (BrokenPipe"));
    assert_eq!(
        summary(&russh::Error::Kex.into()),
        "unknown close (ssh: Key exchange failed)"
    );
    assert_eq!(
        summary(&HandlerError::HostKey("changed".to_owned())),
        "local close (changed)"
    );
}

#[test]
fn signals_are_named() {
    assert_eq!(signal_name(&Sig::TERM), "TERM");
    assert_eq!(signal_name(&Sig::Custom("X\u{1b}[2J".to_owned())), "X[2J");
}

#[test]
fn peer_text_is_cleaned_and_cut() {
    assert_eq!(clean("a\r\nb"), "ab");
    assert_eq!(clean(&"é".repeat(1000)).chars().count(), MAX_REASON_CHARS);
}

#[test]
fn sha1_signatures_are_not_offered() {
    let preferred = preferred_algorithms();
    assert!(!preferred.key.iter().any(|a| a.as_str() == "ssh-rsa"));
    assert!(preferred.key.iter().any(|a| a.as_str() == "rsa-sha2-256"));
}
