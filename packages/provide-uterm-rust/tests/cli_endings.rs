// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A command that relays can always be ended, also while nobody takes what it
//! relays: by whoever started it, and by the loss of its server.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod cli_support;
mod tunnelclient_support;

use std::time::Duration;

use cli_support::{start, Running};
use futures_util::SinkExt as _;
use provide_uterm::tunnelclient::{encode_frame, CHANNEL_DATA, CHANNEL_TCP, FLAG_DATA};
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::tungstenite::Message;
use tunnelclient_support::*;

/// Until everything on the way is full.
const FULL: Duration = Duration::from_secs(1);
/// How long an end may take that somebody asked for: about three seconds.
const STOPPED: Duration = Duration::from_secs(4);
/// How long the loss of the server may take to end a command: about one.
const LOST: Duration = Duration::from_secs(2);
const IS_LOST: &str = "error: the server has ended the tunnel\n";

/// How a command comes to its end.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    Stopped,
    Lost,
}

struct Server {
    url: String,
    peers: mpsc::UnboundedReceiver<Peer>,
}

impl Server {
    async fn new() -> Self {
        let (endpoint, peers) = tunnel_server(0).await;
        let info = json!({
            "tunnel_id": "t1", "ws_endpoint": endpoint, "worker_token": "worker",
            "share_url": "https://h/s/t1", "control_url": "https://h/c/t1",
        });
        let info = info.to_string();
        let length = info.len();
        let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n{info}");
        let (port, _requests) = origin(answer).await;
        Self {
            url: format!("http://127.0.0.1:{port}"),
            peers,
        }
    }

    async fn launch(mut self, command: &str, subject: &[&str]) -> (Running, Peer) {
        let args = [command, "-s", &self.url, "--token", "x"];
        let running = start(&[&args[..], subject].concat());
        // A bind failure ends the command before the server can get a peer.
        within(running.shows(&running.out, "Press Ctrl+C")).await;
        let peer = within(self.peers.recv()).await.expect("a tunnel");
        (running, peer)
    }
}

async fn tunnel(command: &str, subject: &[&str]) -> (Running, Peer) {
    Server::new().await.launch(command, subject).await
}

async fn tcp_tunnel() -> (Running, Peer, TcpStream) {
    // Keep the port reserved while the two server listeners choose their own.
    let (reservation, port) = listener().await;
    let server = Server::new().await;
    let number = port.to_string();
    drop(reservation);
    let (running, peer) = server.launch("tunnel", &[&number]).await;
    let local = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connected");
    (running, peer, local)
}

/// Ends a command whose server is `peer`, and says how long that took.
async fn end(running: Running, peer: Peer, how: How) {
    let began = Instant::now();
    let (ended, most) = if how == How::Stopped {
        let ended = running.stop().await;
        drop(peer);
        (ended, STOPPED)
    } else {
        drop(peer);
        (running.ends().await, LOST)
    };
    let took = began.elapsed();
    let (code, _, err) = ended;
    assert_eq!(code, i32::from(how == How::Lost), "{how:?} {err}");
    assert_eq!(err.ends_with(IS_LOST), how == How::Lost, "{how:?} {err}");
    assert!(took < most, "{how:?} took {took:?}");
}

/// Writes until nothing more is taken.
async fn fill(stream: &mut TcpStream) {
    let much = vec![b'x'; 1 << 16];
    let filling = async { while stream.write_all(&much).await.is_ok() {} };
    assert!(timeout(FULL, filling).await.is_err(), "it is full");
}

#[cfg(unix)]
mod share {
    use rustix::process::{test_kill_process, Pid};

    use super::*;

    /// What the program shows until `end`.
    async fn shown(peer: &mut Peer, end: &str) -> String {
        let mut shown = String::new();
        while !shown.contains(end) {
            let frame = peer.frame().await;
            if frame.channel == CHANNEL_DATA {
                shown.push_str(&String::from_utf8_lossy(&frame.payload));
            }
        }
        shown
    }

    async fn types(peer: &mut Peer, text: &[u8]) {
        let frame = encode_frame(CHANNEL_DATA, text, FLAG_DATA);
        peer.send_bytes(frame).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nobody_takes_what_the_program_shows() {
        for how in [How::Stopped, How::Lost] {
            let script = "echo $$; read go; exec cat /dev/zero";
            let (running, mut peer) = tunnel("share", &["--", "/bin/sh", "-c", script]).await;
            let pid = shown(&mut peer, "\n").await;
            let pid = pid.trim().parse().ok().and_then(Pid::from_raw);
            let pid = pid.expect("a process");
            types(&mut peer, b"go\n").await;
            sleep(FULL).await;
            assert!(test_kill_process(pid).is_ok());
            end(running, peer, how).await;
            assert!(test_kill_process(pid).is_err(), "it goes on");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_program_takes_nothing_that_is_typed() {
        for how in [How::Stopped, How::Lost] {
            let (running, mut peer) = tunnel("share", &["--", "/bin/sleep", "60"]).await;
            let much = vec![b'x'; 1 << 14];
            let typing = async {
                loop {
                    types(&mut peer, &much).await;
                }
            };
            assert!(timeout(FULL, typing).await.is_err());
            end(running, peer, how).await;
        }
    }

    /// Also when it takes its time.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_program_says_last_is_sent() {
        let script = "trap 'sleep 0.3; echo bye; exit' HUP; echo ready; \
                      while :; do sleep 0.1; done";
        let (running, mut peer) = tunnel("share", &["--", "/bin/sh", "-c", script]).await;
        shown(&mut peer, "ready").await;
        let stopped = tokio::spawn(running.stop());
        shown(&mut peer, "bye").await;
        while peer.next().await.is_some() {}
        let (code, _, err) = stopped.await.expect("no panic");
        assert_eq!((code, err.as_str()), (0, ""));
    }

    /// Nor does one that does not want to end keep the command.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_program_does_not_want_to_end() {
        let script = "trap '' HUP; echo $$; while :; do sleep 0.1; done";
        let (running, mut peer) = tunnel("share", &["--", "/bin/sh", "-c", script]).await;
        let pid = shown(&mut peer, "\n").await;
        let pid = pid.trim().parse().ok().and_then(Pid::from_raw);
        end(running, peer, How::Stopped).await;
        assert!(test_kill_process(pid.expect("a process")).is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_takes_what_comes_from_a_port() {
    for how in [How::Stopped, How::Lost] {
        let (running, peer, mut local) = tcp_tunnel().await;
        fill(&mut local).await;
        end(running, peer, how).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_takes_what_goes_to_a_port() {
    for how in [How::Stopped, How::Lost] {
        let (running, mut peer, mut local) = tcp_tunnel().await;
        // Its turn has come once something of it arrives.
        local.write_all(b"x").await.expect("sent");
        while peer.frame().await.channel != CHANNEL_TCP {}
        let much = vec![b'x'; 1 << 16];
        let filling = async {
            loop {
                peer.send_bytes(encode_frame(CHANNEL_TCP, &much, FLAG_DATA))
                    .await;
            }
        };
        assert!(timeout(FULL, filling).await.is_err());
        end(running, peer, how).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_takes_what_is_told_of_requests() {
    for how in [How::Stopped, How::Lost] {
        // Only the tunnel peer should stall. A serial origin can spend the
        // entire shutdown grace period draining the burst of POST bodies.
        const REQUESTS: usize = 40;
        let (listener, target) = listener().await;
        let origin = tokio::spawn(async move {
            let mut handlers = tokio::task::JoinSet::new();
            for _ in 0..REQUESTS {
                let (mut stream, _) = listener.accept().await.expect("accepted");
                handlers.spawn(async move {
                    read_http(&mut stream).await;
                    let reply =
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(reply).await;
                });
            }
            handlers.join_all().await;
        });
        let (running, peer) = tunnel("inspect", &[&target.to_string()]).await;
        let shown = running.shows(&running.err, "listening on http://").await;
        let address = shown.trim_end().rsplit('/').next().expect("an address");
        let body = "x".repeat(200_000);
        let request = format!(
            "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut clients = Vec::new();
        for _ in 0..REQUESTS {
            let mut client = TcpStream::connect(address).await.expect("connected");
            let sent = timeout(FULL, client.write_all(request.as_bytes())).await;
            sent.expect("taken").expect("sent");
            clients.push(client);
        }
        sleep(FULL).await;
        end(running, peer, how).await;
        origin.abort();
        if let Err(error) = origin.await {
            assert!(error.is_cancelled(), "{error}");
        }
    }
}

/// Stops a command that has no server of its own.
async fn stop(running: Running) {
    let began = Instant::now();
    let (code, _, err) = running.stop().await;
    let took = began.elapsed();
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(took < STOPPED, "took {took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_takes_nothing_of_a_remote_host() {
    let (remote, port) = listener().await;
    let port = port.to_string();
    let bind = ["--port", "0", "--bind", "127.0.0.1"];
    let running = start(&[&["proxy", "127.0.0.1", &port][..], &bind].concat());
    let shown = running.shows(&running.out, "\n").await;
    let url = shown.trim_end().rsplit(' ').next().expect("a URL");
    let connected = within(Box::pin(tokio_tungstenite::connect_async(url))).await;
    let _browser = connected.expect("connected");
    let (mut host, _) = within(remote.accept()).await.expect("accepted");
    fill(&mut host).await;
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_telnet_client_takes_nothing_of_a_server() {
    let (upstream, upstream_port) = listener().await;
    let url = format!("ws://127.0.0.1:{upstream_port}/ws");
    let port = listener().await.1.to_string();
    let bind = ["--port", &port, "--bind", "127.0.0.1"];
    let running = start(&[&["listen", &url, "--no-iac-negotiate"][..], &bind].concat());
    running.shows(&running.out, "\n").await;
    let _client = TcpStream::connect(format!("127.0.0.1:{port}")).await;
    let (stream, _) = within(upstream.accept()).await.expect("accepted");
    let mut socket = tokio_tungstenite::accept_async(stream)
        .await
        .expect("handshake");
    let much = "x".repeat(1 << 16);
    let filling = async { while socket.send(Message::text(&much)).await.is_ok() {} };
    assert!(timeout(FULL, filling).await.is_err());
    stop(running).await;
}
