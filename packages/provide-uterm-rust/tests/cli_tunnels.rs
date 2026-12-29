// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm tunnel`, `uterm share` and `uterm inspect` against a tunnel server
//! (Go `tunnel_test.go`, `share_test.go`, `inspect_test.go`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod cli_support;
mod tunnelclient_support;

use cli_support::{start, uterm, Running};
use provide_uterm::tunnelclient::{
    encode_frame, CHANNEL_DATA, CHANNEL_HTTP, CHANNEL_TCP, FLAG_DATA, FLAG_EOF,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tunnelclient_support::*;

type Requests = mpsc::UnboundedReceiver<(String, Vec<u8>)>;

/// An origin that answers with `body`, or refuses.
async fn registrar(status: &str, body: &str) -> (String, Requests) {
    let answer = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let (port, requests) = origin(answer).await;
    (format!("http://127.0.0.1:{port}"), requests)
}

/// A tunnel server: its URL, what is registered and who connects. `rejects`
/// connections are refused.
async fn tunnels(rejects: usize) -> (String, Requests, mpsc::UnboundedReceiver<Peer>) {
    let (endpoint, peers) = tunnel_server(rejects).await;
    let info = json!({
        "tunnel_id": "t1", "ws_endpoint": endpoint, "worker_token": "worker",
        "share_url": "https://h/s/t1", "control_url": "https://h/c/t1",
        "expires_at": 1_800_014_400.0,
    });
    let (server, requests) = registrar("200 OK", &info.to_string()).await;
    (server, requests, peers)
}

/// `out` without the line that says until when the links are good, which it has
/// after `link`. The hour is that of whoever is asked.
fn without_the_end(out: &str, link: &str) -> String {
    let (before, rest) = out.split_once(link).expect("a link");
    let (line, rest) = rest.split_once(".\n").expect("a line");
    let day = "\n  Whoever opens a link may stay until 2027-01-1";
    assert!(line.starts_with(day), "{out}");
    format!("{before}{link}\n{rest}")
}

async fn free_port() -> String {
    listener().await.1.to_string()
}

async fn registered(requests: &mut Requests) -> (String, Value) {
    let (head, body) = within(requests.recv()).await.expect("registration");
    (head, serde_json::from_slice(&body).expect("json"))
}

/// Stops a command, which must take its tunnel down rather than drop it.
async fn stop(running: Running, mut peer: Peer) -> (i32, String, String) {
    let stopped = tokio::spawn(running.stop());
    loop {
        match peer.next().await {
            Some(Message::Close(_)) => break,
            Some(_) => {}
            None => panic!("the tunnel was dropped"),
        }
    }
    drop(peer);
    stopped.await.expect("join")
}

#[tokio::test]
async fn a_port_is_tunneled_and_a_half_closed_connection_still_answered() {
    let (server, mut requests, mut peers) = tunnels(0).await;
    let port = free_port().await;
    let running = start(&["tunnel", &port, "--server", &server, "--token", "s3cret"]);
    let (head, body) = registered(&mut requests).await;
    assert!(head.starts_with("POST /api/tunnels "), "{head}");
    assert!(head.contains("authorization: Bearer s3cret"), "{head}");
    assert!(head.contains("user-agent: uterm-tunnel/1.0"), "{head}");
    let port_number: u16 = port.parse().expect("port");
    assert_eq!(
        body,
        json!({"tunnel_type": "tcp", "display_name": format!("tcp:{port}"),
               "local_port": port_number})
    );
    let mut peer = within(peers.recv()).await.expect("tunnel");
    assert_eq!(peer.authorization.as_deref(), Some("Bearer worker"));
    let open: Value = serde_json::from_slice(&peer.frame().await.payload).expect("open");
    assert_eq!(
        (&open["type"], &open["local_port"]),
        (&json!("open"), &json!(port_number))
    );
    running.shows(&running.out, "Connected.").await;

    let mut local = TcpStream::connect(("127.0.0.1", port_number))
        .await
        .expect("connect");
    local.write_all(b"ping").await.expect("write");
    local.shutdown().await.expect("half-close");
    assert_eq!(peer.frame().await.payload, b"ping");
    assert!(peer.frame().await.is_eof());
    for (data, flags) in [(&b"pong"[..], FLAG_DATA), (b"", FLAG_EOF)] {
        peer.send_bytes(encode_frame(CHANNEL_TCP, data, flags))
            .await;
    }
    let mut answer = Vec::new();
    within(local.read_to_end(&mut answer)).await.expect("read");
    assert_eq!(answer, b"pong");

    let (code, out, err) = stop(running, peer).await;
    let want = format!(
        "Tunneling localhost:{port}...\n  Share: https://h/s/t1\n\n\
         Connected. Press Ctrl+C to stop.\n"
    );
    let out = without_the_end(&out, "https://h/s/t1");
    assert_eq!((code, out, err), (0, want, String::new()));
}

#[tokio::test]
async fn nothing_is_announced_before_there_is_a_tunnel() {
    // Not registered, and why is told without what the server put in it.
    let (server, _requests) = registrar("403 Forbidden", "no\u{1b}[2J").await;
    let port = free_port().await;
    let ls = "/bin/ls";
    for args in [
        &["tunnel", &port, "-s", &server, "--token", "s3cret"][..],
        &["share", "-s", &server, "--token", "s3cret", ls],
        &["inspect", "80", "-s", &server, "--token", "s3cret"],
    ] {
        let (code, out, err) = uterm(args).await;
        assert_eq!(code, 1, "{args:?}");
        assert!(out.is_empty() || out == "Creating tunnel... \n", "{out}");
        assert!(err.starts_with("error: ") && err.contains("403"), "{err}");
        assert!(!err.contains('\u{1b}') && !err.contains("s3cret"), "{err}");
    }
    // Registered, but the tunnel cannot be connected.
    for command in ["tunnel", "share", "inspect"] {
        let (server, _requests, _peers) = tunnels(usize::MAX).await;
        let subject = if command == "share" { ls } else { &port };
        let (code, out, err) = uterm(&[command, "-s", &server, "--token", "x", subject]).await;
        assert_eq!(code, 1, "{command}");
        assert!(
            !out.contains("Connected") && !out.contains("h/s/t1"),
            "{out}"
        );
        assert!(err.starts_with("error: "), "{err}");
    }
    // Registered, without an endpoint.
    let (server, _requests) = registrar("200 OK", "{}").await;
    let (code, _, err) = uterm(&["tunnel", &port, "-s", &server, "--token", "x"]).await;
    let want = "error: server response missing ws_endpoint\n";
    assert_eq!((code, err.as_str()), (1, want));
}

#[tokio::test]
async fn a_port_in_use_registers_nothing() {
    let (server, mut requests, _peers) = tunnels(0).await;
    let (_taken, port) = listener().await;
    let port = port.to_string();
    for args in [
        &["tunnel", &port, "-s", &server, "--token", "x"][..],
        &[
            "inspect",
            "80",
            "--listen-port",
            &port,
            "-s",
            &server,
            "--token",
            "x",
        ],
    ] {
        let (code, out, err) = uterm(args).await;
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(
            err.contains(&format!("cannot listen on 127.0.0.1:{port}")),
            "{err}"
        );
    }
    assert!(requests.try_recv().is_err());
}

#[tokio::test]
async fn a_tunnel_server_is_an_http_url() {
    let port = free_port().await;
    for server in ["ftp://h", "h", "", "http://"] {
        let (code, _, err) = uterm(&["tunnel", &port, "-s", server, "--token", "x"]).await;
        assert_eq!(code, 1, "{server}: {err}");
    }
}

#[tokio::test]
async fn a_token_is_read_from_a_file() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("token");
    std::fs::write(&path, " filed\n").expect("token");
    let path = path.to_str().expect("UTF-8");
    for (given, want) in [
        (&[][..], "Bearer filed"),
        (&["--token", "given"], "Bearer given"),
    ] {
        let (server, mut requests) = registrar("200 OK", "{}").await;
        let mut args = vec!["inspect", "80", "-s", &server, "--token-file", path];
        args.extend(given);
        uterm(&args).await;
        let (head, _) = registered(&mut requests).await;
        assert!(head.contains(&format!("authorization: {want}")), "{head}");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_command_is_shared_until_it_ends() {
    let (server, mut requests, mut peers) = tunnels(0).await;
    let args = [
        "share",
        "-s",
        &server,
        "--token",
        "x",
        "--display-name",
        "demo",
        "--",
    ];
    let script = ["/bin/sh", "-c", "read line; echo got-$line"];
    let running = start(&[&args[..], &script[..]].concat());
    let (_, body) = registered(&mut requests).await;
    assert_eq!(
        body,
        json!({"tunnel_type": "terminal", "display_name": "demo"})
    );
    let mut peer = within(peers.recv()).await.expect("tunnel");
    let keys = encode_frame(CHANNEL_DATA, b"keys\n", FLAG_DATA);
    peer.send_bytes(keys).await;
    let mut seen = Vec::new();
    while !seen.windows(8).any(|w| w == b"got-keys") {
        let frame = peer.frame().await;
        if frame.channel == CHANNEL_DATA {
            seen.extend(frame.payload);
        }
    }
    while peer.next().await.is_some() {}
    let (code, out, err) = running.ends().await;
    let want = "Sharing terminal session...\n  View:    https://h/s/t1\n  \
                Control: https://h/c/t1\n\nConnected. Press Ctrl+C to stop sharing.\n";
    let out = without_the_end(&out, "https://h/c/t1");
    assert_eq!((code, out.as_str(), err.as_str()), (0, want, ""));
}

/// It is no end like any other when it was the server's doing.
#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_that_the_server_ends_is_an_error() {
    let revoked = Some("no longer\u{1b}[2J valid");
    for (command, says) in [
        ("tunnel", None),
        ("share", None),
        ("inspect", None),
        ("tunnel", revoked),
        ("share", revoked),
        ("inspect", revoked),
    ] {
        if command == "share" && !cfg!(unix) {
            continue;
        }
        let (server, _requests, mut peers) = tunnels(0).await;
        let port = free_port().await;
        let subject = if command == "share" {
            &["--", "/bin/sleep", "60"][..]
        } else {
            &[port.as_str()]
        };
        let running = start(&[&[command, "-s", &server, "--token", "x"][..], subject].concat());
        let mut peer = within(peers.recv()).await.expect("tunnel");
        running.shows(&running.out, "Press Ctrl+C").await;
        if let Some(reason) = says {
            let frame = CloseFrame {
                code: 4410.into(),
                reason: reason.into(),
            };
            peer.send(Message::Close(Some(frame))).await;
        }
        drop(peer);
        let (code, _, err) = running.ends().await;
        let why = says.map_or("", |_| ": no longer[2J valid");
        let want = format!("error: the server has ended the tunnel{why}\n");
        assert!(err.ends_with(&want), "{command}: {err}");
        assert_eq!(code, 1, "{command}");
    }
}

/// Nobody may know better than the server why it opens none.
#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_that_is_never_opened_says_why() {
    let detail = json!({"detail": "authentication\u{1b}[2J required"}).to_string();
    for (body, why) in [
        (detail.as_str(), "authentication[2J required"),
        ("not for us", "HTTP 401"),
    ] {
        let (there, _asked) = registrar("401 Unauthorized", body).await;
        let endpoint = there.replacen("http", "ws", 1);
        let info = json!({"tunnel_id": "t1", "ws_endpoint": endpoint, "worker_token": "worker"});
        let (server, _requests) = registrar("200 OK", &info.to_string()).await;
        let port = free_port().await;
        for command in ["tunnel", "share", "inspect"] {
            if command == "share" && !cfg!(unix) {
                continue;
            }
            let subject = if command == "share" {
                &["--", "/bin/sleep", "60"][..]
            } else {
                &[port.as_str()]
            };
            let args = [&[command, "-s", &server, "--token", "x"][..], subject].concat();
            let (code, _, err) = start(&args).ends().await;
            let want = format!("error: the server does not open the tunnel: {why}\n");
            assert_eq!((code, err), (1, want), "{command}");
        }
    }
}

const ANSWER: &str = "HTTP/1.1 200 OK\r\nset-cookie: a=1; Expires=Wed, 01 Jan 2031\r\n\
                      set-cookie: b=2\r\ncontent-length: 2\r\n\r\nok";

/// The next event of the inspection channel; what is printed on the terminal
/// channel meanwhile is added to `terminal`.
async fn event(peer: &mut Peer, kind: &str, terminal: &mut Vec<u8>) -> Value {
    loop {
        let frame = peer.frame().await;
        if frame.channel == CHANNEL_DATA {
            terminal.extend(frame.payload);
        } else if frame.channel == CHANNEL_HTTP {
            let event: Value = serde_json::from_slice(&frame.payload).expect("event");
            if event["type"] == kind {
                return event;
            }
        }
    }
}

#[tokio::test]
async fn traffic_is_inspected_held_and_changed() {
    let (target, mut seen) = origin(ANSWER).await;
    let (server, mut requests, mut peers) = tunnels(0).await;
    let port = target.to_string();
    let held = [
        "--intercept",
        "--intercept-timeout",
        "60",
        "--intercept-timeout-action",
        "drop",
    ];
    let args = ["inspect", &port, "-s", &server, "--token", "x"];
    let running = start(&[&args[..], &held[..]].concat());
    let (_, body) = registered(&mut requests).await;
    assert_eq!(body["display_name"], format!("http:{port}"));
    let mut peer = within(peers.recv()).await.expect("tunnel");
    let mut terminal = Vec::new();
    let state = event(&mut peer, "http_intercept_state", &mut terminal).await;
    assert_eq!(
        (&state["enabled"], &state["timeout_action"]),
        (&json!(true), &json!("drop"))
    );

    // The port nobody chose is told.
    let shown = running
        .shows(&running.err, "proxy listening on http://127.0.0.1:")
        .await;
    let proxy = shown.trim_end().rsplit(':').next().expect("port");
    let proxy: u16 = proxy.parse().expect("port");
    let request = tokio::spawn(roundtrip(
        proxy,
        "POST /%1b]0;pwned%07%9b HTTP/1.1\r\nHost: h\r\nContent-Length: 3\r\n\
         Connection: close\r\n\r\nold",
    ));
    let sent = event(&mut peer, "http_req", &mut terminal).await;
    assert_eq!(sent["intercepted"], true);
    let action = json!({"type": "http_action", "id": sent["id"], "action": "modify",
                        "body_b64": "bG9uZ2VyLWJvZHk="});
    let action = action.to_string();
    peer.send_bytes(encode_frame(CHANNEL_HTTP, action.as_bytes(), FLAG_DATA))
        .await;
    event(&mut peer, "http_res", &mut terminal).await;

    // The changed body has its own length.
    let (head, body) = within(seen.recv()).await.expect("origin");
    assert_eq!(body, b"longer-body");
    assert!(head.contains("content-length: 11"), "{head}");
    // Two cookies stay two.
    let answer = request.await.expect("join");
    assert_eq!(answer.matches("set-cookie:").count(), 2, "{answer}");

    let (code, out, err) = stop(running, peer).await;
    assert_eq!(code, 0, "{err}");
    let want = format!(
        "Creating tunnel... done (t1)\nInspecting HTTP traffic on localhost:{port}\n  \
         Share: https://h/s/t1\n  Intercept: ON (timeout: 60.0s, action: drop)\n\
         Press Ctrl+C to stop.\n\n"
    );
    assert_eq!(without_the_end(&out, "https://h/s/t1"), want);
    // The decoded path drives neither this terminal nor the browser's.
    assert!(err.contains("POST /"), "{err}");
    for shown in [err, String::from_utf8_lossy(&terminal).into_owned()] {
        assert!(!shown.contains(['\u{1b}', '\u{7}', '\u{9b}']), "{shown:?}");
    }
}

#[tokio::test]
async fn a_command_can_be_stopped_before_the_server_answers() {
    // Accepts, and never says a word.
    let (silent, port) = listener().await;
    let server = format!("http://127.0.0.1:{port}");
    let local = free_port().await;
    for subject in [
        ["tunnel", local.as_str()],
        ["share", "/bin/ls"],
        ["inspect", "80"],
    ] {
        let running = start(&[&subject[..], &["-s", &server, "--token", "x"]].concat());
        let (_stream, _) = within(silent.accept()).await.expect("accept");
        let (code, out, err) = running.stop().await;
        assert_eq!((code, err.as_str()), (0, ""), "{subject:?}");
        assert!(!out.contains("Connected"), "{out}");
    }
}
