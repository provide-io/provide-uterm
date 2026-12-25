// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm listen` and `uterm proxy` (Go `listen_test.go`, `proxy_test.go`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod cli_support;
mod tunnelclient_support;

use cli_support::{start, uterm, Running};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tunnelclient_support::*;

async fn free_port() -> String {
    listener().await.1.to_string()
}

#[tokio::test]
async fn a_telnet_client_is_a_session_on_the_server() {
    let (upstream, upstream_port) = listener().await;
    let url = format!("ws://127.0.0.1:{upstream_port}/ws?token=s3cret");
    let port = free_port().await;
    let args = [
        "listen",
        &url,
        "--port",
        &port,
        "--bind",
        "127.0.0.1",
        "--no-iac-negotiate",
    ];
    let running = start(&args);
    let shown = running.shows(&running.out, "\n").await;
    // The token is masked.
    let want = format!(
        "uterm listen  telnet://127.0.0.1:{port}  ->  ws://127.0.0.1:{upstream_port}/ws?***\n"
    );
    assert_eq!(shown, want);

    let port: u16 = port.parse().expect("port");
    let mut client = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    let (stream, _) = within(upstream.accept()).await.expect("accept");
    let mut socket = tokio_tungstenite::accept_async(stream)
        .await
        .expect("handshake");
    within(socket.send(Message::text("hello")))
        .await
        .expect("send");
    let mut seen = Vec::new();
    while !seen.windows(5).any(|w| w == b"hello") {
        let mut buffer = [0u8; 256];
        let read = within(client.read(&mut buffer)).await.expect("read");
        assert!(read > 0);
        seen.extend_from_slice(&buffer[..read]);
    }
    let (code, _, err) = running.stop().await;
    assert_eq!((code, err.as_str()), (0, ""));
}

#[tokio::test]
async fn both_listeners_are_announced_with_how_keys_are_used() {
    let dir = tempfile::tempdir().expect("directory");
    let keys = dir.path().join("keys");
    std::fs::write(&keys, "").expect("keys");
    let keys = keys.to_str().expect("UTF-8");
    let (telnet, ssh) = (free_port().await, free_port().await);
    let args = [
        "listen",
        "ws://h/",
        "--port",
        &telnet,
        "--ssh-port",
        &ssh,
        "--bind",
        "127.0.0.1",
        "--authorized-keys",
        keys,
        "--require-authorized-keys",
    ];
    let running = start(&args);
    let shown = running.shows(&running.out, "ssh://").await;
    let want = format!("ssh://127.0.0.1:{ssh}     ->  ws://h/   [pubkey: {keys} (required)]\n");
    assert!(shown.contains(&want), "{shown}");
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn a_listener_that_makes_no_sense_or_is_open_to_all_is_refused() {
    let port = free_port().await;
    let (_taken, taken) = listener().await;
    let taken = taken.to_string();
    let local = ["--bind", "127.0.0.1"];
    for (args, want) in [
        (
            vec!["--port", "0"],
            "at least one of --port or --ssh-port must be non-zero",
        ),
        (
            vec!["--require-authorized-keys"],
            "--require-authorized-keys requires --authorized-keys to be set",
        ),
        (vec!["--port", &port], "telnet"),
        (vec!["--port", "0", "--ssh-port", &port], "SSH"),
        ([&["--port", &taken], &local[..]].concat(), ""),
        (
            [&["--port", "0", "--ssh-port", &taken], &local[..]].concat(),
            "",
        ),
    ] {
        let (code, out, err) = uterm(&[&["listen", "ws://h/"], &args[..]].concat()).await;
        assert_eq!((code, out.as_str()), (1, ""), "{args:?}");
        assert!(err.starts_with("error: "), "{err}");
        assert!(
            err.to_lowercase().contains(&want.to_lowercase()),
            "{args:?}: {err}"
        );
    }
    let (code, _, err) = uterm(&[
        "listen",
        "http://h/",
        "--port",
        &port,
        "--bind",
        "127.0.0.1",
    ])
    .await;
    assert_eq!(code, 1, "{err}");
}

type Browser = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Starts a proxy to `remote` and returns where it listens.
async fn proxy(remote: u16, more: &[&str]) -> (Running, String) {
    let remote = remote.to_string();
    let args = [
        "proxy",
        "127.0.0.1",
        &remote,
        "--port",
        "0",
        "--bind",
        "127.0.0.1",
    ];
    let running = start(&[&args[..], more].concat());
    let shown = running.shows(&running.out, "\n").await;
    let prefix = format!("uterm proxy  telnet://127.0.0.1:{remote}  ->  ");
    let url = shown.strip_prefix(&prefix).expect("banner").trim_end();
    (running, url.to_owned())
}

async fn browser(url: &str) -> Browser {
    let connected = within(Box::pin(tokio_tungstenite::connect_async(url))).await;
    connected.expect("connect").0
}

async fn text(browser: &mut Browser, want: &str) {
    let mut seen = String::new();
    while !seen.contains(want) {
        match within(browser.next())
            .await
            .expect("open")
            .expect("message")
        {
            Message::Text(text) => seen.push_str(&text),
            Message::Ping(_) => {}
            other => panic!("{other:?} after {seen:?}"),
        }
    }
}

async fn close_code(browser: &mut Browser) -> u16 {
    loop {
        match within(browser.next()).await {
            Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
            Some(Ok(_)) => {}
            other => panic!("{other:?}"),
        }
    }
}

async fn read_until(remote: &mut TcpStream, want: &[u8]) {
    let mut seen = Vec::new();
    while !seen.windows(want.len()).any(|w| w == want) {
        let mut buffer = [0u8; 256];
        let read = within(remote.read(&mut buffer)).await.expect("read");
        assert!(read > 0, "{seen:?}");
        seen.extend_from_slice(&buffer[..read]);
    }
}

#[tokio::test]
async fn a_browser_is_connected_to_the_remote_host() {
    let (remote, port) = listener().await;
    let (running, url) = proxy(port, &["--path", "/bbs"]).await;
    assert!(url.ends_with("/bbs"), "{url}");
    let mut browser = browser(&url).await;
    let (mut host, _) = within(remote.accept()).await.expect("accept");
    // A character split between two reads is one character.
    host.write_all(b"\xe2\x94").await.expect("write");
    host.write_all(b"\x80 login: ").await.expect("write");
    text(&mut browser, "\u{2500} login: ").await;
    for message in [Message::text("tim\r"), Message::binary(b"raw".to_vec())] {
        within(browser.send(message)).await.expect("send");
    }
    read_until(&mut host, b"raw").await;
    drop(host);
    assert_eq!(close_code(&mut browser).await, 1000);

    // Stopping ends the sessions that are left.
    let mut second = self::browser(&url).await;
    let (_host, _) = within(remote.accept()).await.expect("accept");
    let stopped = tokio::spawn(running.stop());
    assert_eq!(close_code(&mut second).await, 1001);
    drop(second);
    let (code, _, err) = stopped.await.expect("join");
    assert_eq!((code, err.as_str()), (0, ""));
}

#[tokio::test]
async fn a_remote_that_is_not_there_is_told_to_the_browser() {
    let (gone, port) = listener().await;
    drop(gone);
    let (running, url) = proxy(port, &[]).await;
    assert_eq!(close_code(&mut browser(&url).await).await, 1011);
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn only_a_websocket_on_the_path_is_served() {
    let (_remote, port) = listener().await;
    let (running, url) = proxy(port, &[]).await;
    let proxy: u16 = {
        let address = url.strip_prefix("ws://127.0.0.1:").expect("address");
        address
            .split('/')
            .next()
            .expect("port")
            .parse()
            .expect("port")
    };
    let path = "/ws/terminal";
    assert!(url.ends_with(path), "{url}");
    let upgrade = "Connection: upgrade, close\r\nUpgrade: websocket\r\n";
    for (request, want) in [
        ("GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n".to_owned(), "404"),
        (format!("GET {path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n"), "426"),
        (format!("GET {path} HTTP/1.1\r\nHost: h\r\n{upgrade}Sec-WebSocket-Version: 13\r\n\r\n"), "426"),
        (format!("GET {path} HTTP/1.1\r\nHost: h\r\n{upgrade}Sec-WebSocket-Version: 8\r\nSec-WebSocket-Key: x\r\n\r\n"), "426"),
        ("nonsense\r\n\r\n".to_owned(), "400"),
    ] {
        let answer = roundtrip(proxy, &request).await;
        assert!(answer.starts_with(&format!("HTTP/1.1 {want}")), "{request}: {answer}");
    }
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn a_client_that_is_done_sending_is_still_answered() {
    let (_remote, port) = listener().await;
    let (running, url) = proxy(port, &[]).await;
    let address = url.strip_prefix("ws://").expect("ws");
    let address = address.split('/').next().expect("an address");
    for requests in 1..=3 {
        let mut client = within(TcpStream::connect(address))
            .await
            .expect("connected");
        let request = "GET / HTTP/1.1\r\nHost: h\r\n\r\n".repeat(requests);
        client.write_all(request.as_bytes()).await.expect("sent");
        client.shutdown().await.expect("half closed");
        let mut answer = String::new();
        let read = within(client.read_to_string(&mut answer)).await;
        read.expect("answered");
        assert_eq!(answer.matches("HTTP/1.1 404").count(), requests, "{answer}");
    }
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn a_proxy_that_cannot_work_is_refused_at_once() {
    let taken = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = taken.local_addr().expect("address").port().to_string();
    let (code, out, err) =
        uterm(&["proxy", "h", "23", "--port", &port, "--bind", "127.0.0.1"]).await;
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("cannot listen on"), "{err}");
    let (code, _, err) = uterm(&["proxy", "h", "22", "--transport", "ssh"]).await;
    assert_eq!(code, 1);
    assert!(err.contains("no SSH credentials"), "{err}");
}
