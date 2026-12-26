// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The SSH transport against an in-test russh server: the Go port's live
//! tests plus the host-key policy.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use provide_uterm::transports::*;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{key::safe_rng, Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Pty, Sig};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const SOON: Duration = Duration::from_secs(10);
const PASSWORD: &str = "pw"; // pragma: allowlist secret
const PASSPHRASE: &str = "open sesame"; // pragma: allowlist secret

/// What the server does when the shell starts.
#[derive(Clone, Default)]
enum Shell {
    /// Greets, then echoes.
    #[default]
    Echo,
    Exit(u32),
    /// Says this once it is asked, and exits.
    LastWords(&'static [u8]),
    Signal(Sig),
    /// Sends EOF and leaves the channel open.
    EofOnly,
    Close,
    Disconnect,
    /// Never takes what it is sent.
    Stall,
    /// Closes the channel, or answers with this much output, instead of
    /// answering the request.
    Unanswered(usize),
}

/// How the server behaves.
#[derive(Clone, Default)]
struct Behaviour {
    shell: Shell,
    authorized: Option<PublicKey>,
    refuse_session: bool,
    refuse_pty: bool,
    refuse_shell: bool,
}

struct Server {
    behaviour: Behaviour,
    events: mpsc::UnboundedSender<String>,
    handle: Arc<Mutex<Option<server::Handle>>>,
}

impl Server {
    fn tell(&self, event: impl Into<String>) {
        // A test that no longer listens does not care.
        let _ = self.events.send(event.into());
    }
}

impl server::Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.tell(format!("password for {user}"));
        Ok(if password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        self.tell(format!("key for {user}: {}", key.algorithm));
        let known = self.behaviour.authorized.as_ref();
        let accepted = known.is_some_and(|k| k.key_data() == key.public_key.key_data());
        Ok(if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.behaviour.refuse_session {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
        } else {
            reply.accept().await;
        }
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.tell(format!("pty {term} {cols}x{rows} {modes:?}"));
        if self.behaviour.refuse_pty {
            session.channel_failure(channel)
        } else {
            session.channel_success(channel)
        }
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.behaviour.refuse_shell {
            return session.channel_failure(channel);
        }
        if let Shell::Unanswered(output) = self.behaviour.shell {
            session.data(channel, vec![b'x'; output])?;
            return session.close(channel);
        }
        // Output ahead of the reply must not be lost, nor stderr break it.
        session.extended_data(channel, 1, &b"aside "[..])?;
        session.data(channel, &b"early "[..])?;
        session.channel_success(channel)?;
        match &self.behaviour.shell {
            Shell::Echo => session.data(channel, &b"hello"[..]),
            Shell::Exit(status) => {
                session.exit_status_request(channel, *status)?;
                session.eof(channel)?;
                session.close(channel)
            }
            Shell::Signal(signal) => {
                session.exit_signal_request(channel, signal.clone(), false, "", "")?;
                session.close(channel)
            }
            Shell::EofOnly => session.eof(channel),
            Shell::Close => session.close(channel),
            Shell::LastWords(_) | Shell::Stall | Shell::Unanswered(_) => Ok(()),
            Shell::Disconnect => {
                *self.handle.lock().unwrap() = Some(session.handle());
                Ok(())
            }
        }
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if matches!(self.behaviour.shell, Shell::Stall) {
            return std::future::pending().await;
        }
        if let Shell::LastWords(words) = self.behaviour.shell {
            session.data(channel, words)?;
            return session.close(channel);
        }
        session.data(channel, data.to_vec())
    }

    async fn window_change_request(
        &mut self,
        _: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.tell(format!("resize {cols}x{rows}"));
        Ok(())
    }

    async fn channel_close(&mut self, _: ChannelId, _: &mut Session) -> Result<(), Self::Error> {
        self.tell("channel closed");
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.tell("connection over");
    }
}

struct Running {
    port: u16,
    host_key: PublicKey,
    events: mpsc::UnboundedReceiver<String>,
    handle: Arc<Mutex<Option<server::Handle>>>,
}

impl Running {
    /// Skips to the first event starting with `prefix`.
    async fn event(&mut self, prefix: &str) -> String {
        let find = async {
            loop {
                let event = self.events.recv().await.expect("server is gone");
                if event.starts_with(prefix) {
                    return event;
                }
            }
        };
        tokio::time::timeout(SOON, find).await.expect(prefix)
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

/// Serves connections on a loopback port until the test's runtime ends.
async fn serve(behaviour: Behaviour) -> Running {
    let host_key = new_key();
    let public = host_key.public_key().clone();
    let mut config = server::Config::default();
    config.keys = vec![host_key];
    config.auth_rejection_time = Duration::ZERO;
    let config = Arc::new(config);
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tell, events) = mpsc::unbounded_channel();
    let handle = Arc::new(Mutex::new(None));
    let shared = Arc::clone(&handle);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let server = Server {
                behaviour: behaviour.clone(),
                events: tell.clone(),
                handle: Arc::clone(&shared),
            };
            // A client that rejects the host key fails the handshake.
            if let Ok(session) = server::run_stream(Arc::clone(&config), stream, server).await {
                tokio::spawn(session);
            }
        }
    });
    Running {
        port,
        host_key: public,
        events,
        handle,
    }
}

fn options() -> ConnectOptions {
    ConnectOptions {
        timeout: SOON,
        ssh: SshOptions {
            user: "u".to_owned(),
            password: Some(PASSWORD.to_owned()),
            insecure_skip_host_key_verify: true,
            ..SshOptions::default()
        },
        ..ConnectOptions::default()
    }
}

async fn try_connect(port: u16, options: &ConnectOptions) -> Result<SshTransport, TransportError> {
    let transport = SshTransport::new();
    let connected = transport.connect("127.0.0.1", port, options).await;
    assert_eq!(transport.is_connected(), connected.is_ok());
    connected.map(|()| transport)
}

async fn read_until(transport: &SshTransport, want: &[u8]) {
    let mut got = Vec::new();
    while got != want {
        assert!(want.starts_with(&got), "got {got:?}, want {want:?}");
        got.extend(transport.receive(4096, SOON).await.unwrap());
    }
}

/// Reads to the end and returns how it ended.
async fn end_of(transport: &SshTransport) -> TransportClose {
    loop {
        match transport.receive(4096, SOON).await {
            Ok(data) => assert!(!data.is_empty(), "the close never surfaced"),
            Err(TransportError::Closed(error)) => {
                assert!(!transport.is_connected());
                return error.close;
            }
            Err(other) => panic!("want a close, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_session_opens_a_pty_and_carries_data() {
    let mut server = serve(Behaviour::default()).await;
    let options = ConnectOptions {
        cols: 132,
        rows: 43,
        term: "xterm-256color".to_owned(),
        ..options()
    };
    let transport = try_connect(server.port, &options).await.unwrap();
    assert_eq!(transport.peer_ip(), Some(Ipv4Addr::LOCALHOST.into()));
    let pty = server.event("pty").await;
    let modes = "[(ECHO, 1), (TTY_OP_ISPEED, 14400), (TTY_OP_OSPEED, 14400)]";
    assert_eq!(pty, format!("pty xterm-256color 132x43 {modes}"));
    read_until(&transport, b"early hello").await;

    transport.send(b"ls\r").await.unwrap();
    read_until(&transport, b"ls\r").await;
    transport.set_size(100, 40).await.unwrap();
    assert_eq!(server.event("resize").await, "resize 100x40");

    transport.disconnect().await.unwrap();
    server.event("channel closed").await;
    assert!(!transport.is_connected());
    assert_eq!(transport.peer_ip(), None);
    let error = transport.send(b"x").await.unwrap_err();
    assert!(matches!(error, TransportError::NotConnected));
}

#[tokio::test]
async fn a_chunk_is_split_to_max_bytes() {
    let server = serve(Behaviour::default()).await;
    let transport = try_connect(server.port, &options()).await.unwrap();
    read_until(&transport, b"early hello").await;
    transport.send(b"abcdef").await.unwrap();
    for want in [&b"abcd"[..], b"ef"] {
        assert_eq!(transport.receive(4, SOON).await.unwrap(), want);
    }
    let quiet = transport.receive(4, Duration::from_millis(20)).await;
    assert_eq!(quiet.unwrap(), b"");
    assert!(transport.is_connected());
    for error in [
        transport.receive(0, SOON).await.unwrap_err(),
        transport.set_size(80, 0).await.unwrap_err(),
    ] {
        assert!(matches!(error, TransportError::InvalidParameter { .. }));
    }
}

#[tokio::test]
async fn a_large_transfer_arrives_whole() {
    let server = serve(Behaviour::default()).await;
    let transport = try_connect(server.port, &options()).await.unwrap();
    read_until(&transport, b"early hello").await;
    // Larger than a packet, so it is fragmented and reassembled.
    let data: Vec<u8> = (0u8..=250).cycle().take(300_000).collect();
    let (sent, ()) = tokio::join!(transport.send(&data), async {
        let mut got = Vec::new();
        while got.len() < data.len() {
            got.extend(transport.receive(65536, SOON).await.unwrap());
        }
        assert!(got == data);
    });
    sent.unwrap();
}

#[tokio::test]
async fn how_the_shell_ended_is_the_close_reason() {
    for (shell, summary) in [
        (Shell::Exit(3), "remote close exit status 3"),
        (Shell::Exit(0), "remote close exit status 0"),
        (Shell::Signal(Sig::TERM), "remote close signal TERM"),
        (Shell::Close, "remote close"),
        // The exit status never comes; the wait for it is bounded.
        (Shell::EofOnly, "remote close"),
    ] {
        let behaviour = Behaviour {
            shell,
            ..Behaviour::default()
        };
        let server = serve(behaviour).await;
        let transport = try_connect(server.port, &options()).await.unwrap();
        assert_eq!(end_of(&transport).await.summary(), summary);
    }
}

#[tokio::test]
async fn a_disconnect_message_is_the_close_reason() {
    let server = serve(Behaviour {
        shell: Shell::Disconnect,
        ..Behaviour::default()
    })
    .await;
    let transport = try_connect(server.port, &options()).await.unwrap();
    let handle = server.handle.lock().unwrap().take().unwrap();
    let reason = "going\r\n down".to_owned();
    let code = russh::Disconnect::ByApplication;
    handle
        .disconnect(code, reason, String::new())
        .await
        .unwrap();
    assert_eq!(
        end_of(&transport).await.summary(),
        "remote close going down"
    );
}

#[tokio::test]
async fn a_send_after_the_peer_closed_reports_its_close() {
    let server = serve(Behaviour {
        shell: Shell::Exit(1),
        ..Behaviour::default()
    })
    .await;
    let transport = try_connect(server.port, &options()).await.unwrap();
    // The shell's greeting is taken, so the reader reaches the close by itself.
    read_until(&transport, b"early ").await;
    let noticed = async {
        while transport.is_connected() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(SOON, noticed).await.unwrap();
    let error = transport.send(b"x").await.unwrap_err();
    let TransportError::Closed(error) = error else {
        panic!("want a close, got {error:?}");
    };
    assert_eq!(
        error.to_string(),
        "Send failed (remote close exit status 1)"
    );
}

#[tokio::test]
async fn what_the_peer_said_last_outlives_a_failed_send() {
    let server = serve(Behaviour {
        shell: Shell::LastWords(b"last words"),
        ..Behaviour::default()
    })
    .await;
    let transport = try_connect(server.port, &options()).await.unwrap();
    read_until(&transport, b"early ").await;
    transport.send(b"x").await.unwrap();
    // Nobody receives; the reader notices the end on its own.
    let noticed = async {
        while transport.is_connected() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(SOON, noticed).await.unwrap();
    for _ in 0..2 {
        transport.send(b"x").await.unwrap_err();
    }
    read_until(&transport, b"last words").await;
    assert_eq!(end_of(&transport).await.summary(), "remote close");
}

#[tokio::test]
async fn a_disconnect_wakes_a_waiting_receive() {
    let server = serve(Behaviour::default()).await;
    let transport = try_connect(server.port, &options()).await.unwrap();
    read_until(&transport, b"early hello").await;
    let (received, disconnected) = tokio::join!(transport.receive(1, SOON), transport.disconnect());
    disconnected.unwrap();
    let error = received.unwrap_err().to_string();
    assert_eq!(error, "Connection closed (local close)");
}

#[tokio::test]
async fn a_refused_request_fails_the_connect() {
    for behaviour in [
        Behaviour {
            refuse_session: true,
            ..Behaviour::default()
        },
        Behaviour {
            refuse_pty: true,
            ..Behaviour::default()
        },
        Behaviour {
            refuse_shell: true,
            ..Behaviour::default()
        },
        Behaviour {
            shell: Shell::Unanswered(0),
            ..Behaviour::default()
        },
        Behaviour {
            // More than is kept while waiting for the answer.
            shell: Shell::Unanswered((1 << 20) + 1),
            ..Behaviour::default()
        },
    ] {
        let server = serve(behaviour).await;
        let error = try_connect(server.port, &options()).await.err().unwrap();
        assert!(matches!(error, TransportError::Connect { .. }), "{error:?}");
    }
}

fn verifying(files: Vec<std::path::PathBuf>) -> ConnectOptions {
    let mut options = options();
    options.ssh.insecure_skip_host_key_verify = false;
    options.ssh.known_hosts_files = files;
    options
}

#[tokio::test]
async fn an_unverifiable_host_is_refused_before_dialing() {
    let mut server = serve(Behaviour::default()).await;
    let missing = tempfile::tempdir().unwrap().path().join("missing");
    let mut no_auth = options();
    no_auth.ssh.password = None;
    for options in [verifying(vec![]), no_auth] {
        let error = try_connect(server.port, &options).await.err().unwrap();
        assert!(
            matches!(error, TransportError::InvalidParameter { .. }),
            "{error:?}"
        );
    }
    // Which may be there the next time.
    let gone = try_connect(server.port, &verifying(vec![missing])).await;
    let error = gone.err().unwrap();
    assert!(matches!(error, TransportError::Other(_)), "{error:?}");
    assert!(error.to_string().contains("missing"), "{error}");
    server.events.try_recv().unwrap_err();
}

#[tokio::test]
async fn known_hosts_decides_which_host_key_is_accepted() {
    let mut server = serve(Behaviour::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("known_hosts");
    let entry =
        |port: u16, key: &PublicKey| format!("[127.0.0.1]:{port} {}\n", key.to_openssh().unwrap());
    let (port, key) = (server.port, server.host_key.clone());
    let other = new_key().public_key().clone();
    let options = verifying(vec![file.clone()]);

    std::fs::write(&file, entry(port, &key)).unwrap();
    try_connect(port, &options).await.unwrap();
    server.event("password").await;

    for text in [
        entry(port, &other),
        String::new(),
        entry(port, &key) + &format!("@revoked * {}\n", key.to_openssh().unwrap()),
    ] {
        std::fs::write(&file, text).unwrap();
        let error = try_connect(port, &options).await.err().unwrap();
        assert!(
            matches!(error, TransportError::HostKeyRejected(_)),
            "{error:?}"
        );
        while let Ok(event) = server.events.try_recv() {
            assert!(!event.starts_with("password"), "no credential may leak");
        }
    }
}

#[tokio::test]
async fn a_key_logs_in_and_is_tried_before_the_password() {
    let key = new_key();
    let encrypted = key.encrypt(&mut safe_rng(), PASSPHRASE).unwrap();
    let pem = |key: &PrivateKey| key.to_openssh(LineEnding::LF).unwrap().as_bytes().to_vec();
    let behaviour = Behaviour {
        authorized: Some(key.public_key().clone()),
        ..Behaviour::default()
    };
    let mut server = serve(behaviour).await;
    let with_key = |pem, passphrase: Option<&str>, password: Option<&str>| {
        let mut options = options();
        options.ssh.password = password.map(str::to_owned);
        options.ssh.keys = vec![SshKeyAuth {
            private_key_pem: pem,
            passphrase: passphrase.map(str::to_owned),
        }];
        options
    };
    let plain = with_key(pem(&key), None, Some(PASSWORD));
    try_connect(server.port, &plain).await.unwrap();
    assert!(server.events.recv().await.unwrap().starts_with("key for u"));

    let locked = with_key(pem(&encrypted), Some(PASSPHRASE), None);
    try_connect(server.port, &locked).await.unwrap();

    // Every key is tried.
    let mut several = with_key(pem(&new_key()), None, None);
    several.ssh.keys.extend(plain.ssh.keys.clone());
    try_connect(server.port, &several).await.unwrap();

    // A key the server does not know falls back to the password.
    let unknown = with_key(pem(&new_key()), None, Some(PASSWORD));
    try_connect(server.port, &unknown).await.unwrap();
    server.event("password").await;

    let refused = with_key(pem(&new_key()), None, None);
    let error = try_connect(server.port, &refused).await.err().unwrap();
    assert!(matches!(error, TransportError::AuthenticationFailed { .. }));
    for broken in [
        with_key(pem(&encrypted), Some("wrong"), None),
        with_key(pem(&encrypted), None, None),
        with_key(b"not a key".to_vec(), None, None),
        with_key(b"\xff".to_vec(), None, None),
    ] {
        let error = try_connect(server.port, &broken).await.err().unwrap();
        assert!(
            matches!(error, TransportError::InvalidParameter { .. }),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn an_rsa_key_signs_with_sha2() {
    let config = russh::keys::ssh_key::private::RsaKeypair::random(&mut safe_rng(), 2048).unwrap();
    let key = PrivateKey::from(config);
    let mut server = serve(Behaviour {
        authorized: Some(key.public_key().clone()),
        ..Behaviour::default()
    })
    .await;
    let mut options = options();
    options.ssh.password = None;
    options.ssh.keys = vec![SshKeyAuth {
        private_key_pem: key.to_openssh(LineEnding::LF).unwrap().as_bytes().to_vec(),
        passphrase: None,
    }];
    try_connect(server.port, &options).await.unwrap();
    let event = server.event("key").await;
    assert!(event.contains("rsa-sha2-"), "{event}");
}

#[tokio::test]
async fn a_wrong_password_is_reported_without_it() {
    let server = serve(Behaviour::default()).await;
    let mut options = options();
    options.ssh.password = Some("hunter2".to_owned());
    let error = try_connect(server.port, &options).await.err().unwrap();
    let shown = format!("{error} {error:?}");
    assert_eq!(
        error.to_string(),
        "ssh authentication failed for user \"u\""
    );
    assert!(!shown.contains("hunter2"));
}

#[tokio::test]
async fn a_server_that_is_not_ssh_fails_the_connect() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let options = options();
    let (connected, ()) = tokio::join!(try_connect(port, &options), async {
        let (mut stream, _) = listener.accept().await.unwrap();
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
        let (error, _stream) = tokio::join!(try_connect(port, &options), async {
            let (mut stream, _) = listener.accept().await.unwrap();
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

#[tokio::test]
async fn a_peer_that_takes_nothing_cannot_block_forever() {
    let server = serve(Behaviour {
        shell: Shell::Stall,
        ..Behaviour::default()
    })
    .await;
    let options = ConnectOptions {
        write_timeout: Duration::from_millis(200),
        ..options()
    };
    let transport = try_connect(server.port, &options).await.unwrap();
    let data = vec![b'x'; 1 << 20];
    let fill = async {
        loop {
            // Fills the channel's window, then stalls.
            if let Err(error) = transport.send(&data).await {
                return error;
            }
        }
    };
    let error = tokio::time::timeout(SOON, fill).await.unwrap();
    assert!(error.to_string().contains("write timeout"), "{error}");
    assert!(!transport.is_connected());
    read_until(&transport, b"early ").await;
    // The peer says no more, and does not end it either.
    let close = end_of(&transport).await;
    assert_eq!(close.summary(), "local close write timeout");
}

#[tokio::test]
async fn bad_arguments_and_no_connection_are_refused() {
    let server = serve(Behaviour::default()).await;
    let transport = SshTransport::new();
    for unconnected in [
        transport.send(b"x").await.unwrap_err(),
        transport.set_size(80, 24).await.unwrap_err(),
        transport.receive(1, SOON).await.unwrap_err(),
    ] {
        assert!(matches!(unconnected, TransportError::NotConnected));
    }
    for (host, options) in [
        ("", options()),
        (
            "127.0.0.1",
            ConnectOptions {
                cols: 0,
                ..options()
            },
        ),
        (
            "127.0.0.1",
            ConnectOptions {
                ssh: SshOptions::default(),
                ..options()
            },
        ),
    ] {
        let refused = transport.connect(host, server.port, &options).await;
        assert!(refused.is_err(), "{host:?}");
    }
    transport
        .connect("127.0.0.1", server.port, &options())
        .await
        .unwrap();
    assert!(transport.set_size(0, 24).await.is_err());
    assert!(transport.receive(0, SOON).await.is_err());
    // None of them cost the connection.
    assert!(transport.is_connected());
}

/// Two connects at once leave one connection, and the other is closed.
#[tokio::test]
async fn racing_connects_leave_one_connection() {
    let mut server = serve(Behaviour::default()).await;
    let transport = SshTransport::new();
    let options = options();
    let (first, second) = tokio::join!(
        transport.connect("127.0.0.1", server.port, &options),
        transport.connect("127.0.0.1", server.port, &options),
    );
    first.unwrap();
    second.unwrap();
    server.event("connection over").await;
    assert!(transport.is_connected());
    read_until(&transport, b"early hello").await;
}
