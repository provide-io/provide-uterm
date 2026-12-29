// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;

use super::*;
use crate::transports::SshOptions;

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

fn options() -> ConnectOptions {
    ConnectOptions {
        timeout: Duration::from_secs(10),
        ssh: SshOptions {
            user: "u".to_owned(),
            password: Some("unused".to_owned()), // pragma: allowlist secret
            insecure_skip_host_key_verify: true,
            ..SshOptions::default()
        },
        ..ConnectOptions::default()
    }
}

/// Who comes to `listener`, which must not be waited for when nobody dials.
async fn called(listener: &TcpListener) -> tokio::net::TcpStream {
    let call = tokio::time::timeout(Duration::from_secs(10), listener.accept());
    call.await.expect("a call").unwrap().0
}

async fn dial(port: u16, options: &ConnectOptions) -> Result<(), TransportError> {
    let transport = SshTransport::new();
    transport.connect("127.0.0.1", port, options).await
}

#[tokio::test]
async fn a_server_that_is_not_ssh_fails_the_connect() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let options = options();
    let (connected, ()) = tokio::join!(dial(port, &options), async {
        let mut stream = called(&listener).await;
        stream.write_all(b"not-ssh\r\n").await.unwrap();
    });
    let error = connected.err().unwrap();
    assert!(matches!(error, TransportError::Connect { .. }), "{error:?}");
}

/// The bound is on all of the dial: a server may accept and say nothing, or say
/// who it is and no more.
#[tokio::test]
async fn a_server_that_never_speaks_times_out() {
    assert_eq!(ConnectOptions::default().timeout, Duration::from_secs(30));
    for said in ["", "SSH-2.0-silent\r\n"] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let options = ConnectOptions {
            timeout: Duration::from_millis(100),
            ..options()
        };
        let (error, _stream) = tokio::join!(dial(port, &options), async {
            let mut stream = called(&listener).await;
            stream.write_all(said.as_bytes()).await.unwrap();
            stream
        });
        let error = error.err().unwrap();
        assert!(
            matches!(error, TransportError::ConnectTimeout { .. }),
            "{said:?} {error:?}"
        );
    }
}
