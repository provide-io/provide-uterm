// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The WebSocket client and tunnel registration against real loopback servers
//! (the Go port's `client_test.go`, `cover_residual_test.go`, `tunnelreg`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod tunnelclient_support;

use std::time::Duration;

use provide_uterm::tunnelclient::*;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tunnelclient_support::*;

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

#[tokio::test]
async fn connect_send_receive() {
    let (client, mut peer) = connected("tok123").await;
    assert!(client.connected());
    assert_eq!(peer.authorization.as_deref(), Some("Bearer tok123"));

    client
        .send_data(b"payload", CHANNEL_DATA)
        .await
        .expect("send");
    let echoed = peer.bytes().await;
    peer.send_bytes(echoed).await;
    let frame = within(client.recv()).await.expect("recv");
    assert_eq!(
        (frame.channel, frame.payload.as_slice()),
        (CHANNEL_DATA, &b"payload"[..])
    );

    // A text message is read as latin-1, as the reference reads it.
    peer.send(Message::text("\u{0}\u{0}{\"type\":\"h\u{e9}\"}"))
        .await;
    let control = within(client.recv()).await.expect("recv");
    assert!(control.is_control());
    assert_eq!(control.payload, b"{\"type\":\"h\xe9\"}");
    peer.send(Message::text("\u{1}\u{0}\u{2603}")).await;
    assert!(matches!(
        within(client.recv()).await,
        Err(ClientError::NotLatin1)
    ));

    peer.send_bytes(b"raw-bytes".to_vec()).await;
    assert_eq!(within(client.recv_raw()).await.expect("raw"), b"raw-bytes");
    peer.send(Message::text("text-bytes")).await;
    assert_eq!(
        within(client.recv_message()).await.expect("message"),
        (true, b"text-bytes".to_vec())
    );
    peer.send_bytes(vec![1]).await;
    assert!(matches!(
        within(client.recv()).await,
        Err(ClientError::Protocol(ProtocolError::FrameTooShort))
    ));
}

#[tokio::test]
async fn control_resize_and_eof() {
    let (client, mut peer) = connected("").await;
    assert_eq!(peer.authorization, None);
    client.open_terminal(80, 24).await.expect("open");
    client.send_resize(100, 40).await.expect("resize");
    client
        .send_control(&object(&json!({"type": "ping"})))
        .await
        .expect("control");
    client.send_eof(CHANNEL_DATA).await.expect("eof");
    assert_eq!(peer.bytes().await, open_terminal_frame(80, 24));
    assert_eq!(peer.bytes().await, resize_frame(100, 40));
    assert_eq!(peer.frame().await.payload, br#"{"type":"ping"}"#);
    assert!(peer.frame().await.is_eof());
    assert!(matches!(
        client.send_control(&object(&json!({"no": "type"}))).await,
        Err(ClientError::Protocol(ProtocolError::MissingType))
    ));
    assert!(matches!(
        client.send_raw(vec![0; MAX_SEND_BYTES + 1]).await,
        Err(ClientError::TooLarge)
    ));
    let serve_close = async { while peer.next().await.is_some() {} };
    // The handshake completes without running into the close timeout.
    let both = async { tokio::join!(client.close(), serve_close) };
    tokio::time::timeout(Duration::from_secs(5), both)
        .await
        .expect("prompt close");
    assert!(!client.connected());
}

#[tokio::test]
async fn not_connected() {
    let client = Client::new("ws://127.0.0.1:1", "").expect("client");
    assert!(!client.connected());
    let gone = |r: Result<(), ClientError>| matches!(r, Err(ClientError::NotConnected));
    assert!(gone(client.send_data(b"x", CHANNEL_DATA).await));
    assert!(gone(client.send_eof(CHANNEL_DATA).await));
    assert!(gone(
        client.send_control(&object(&json!({"type": "x"}))).await
    ));
    assert!(gone(client.recv().await.map(|_| ())));
    assert!(gone(client.recv_raw().await.map(|_| ())));
    assert!(gone(client.recv_message().await.map(|_| ())));
    client.close().await;
}

#[test]
fn parameters_are_validated() {
    for url in ["", "127.0.0.1:1", "http://127.0.0.1", "ws://", "ws://a b"] {
        assert!(
            matches!(Client::new(url, ""), Err(ClientError::InvalidUrl)),
            "{url}"
        );
    }
    assert!(matches!(
        Client::new("ws://h", "a\r\nX: y"),
        Err(ClientError::InvalidToken)
    ));
    let client = || Client::new("wss://h:1/p", "secret-token").expect("client");
    let printed = format!("{:?}", client());
    assert!(!printed.contains("secret-token"), "{printed}");
    for options in [
        ClientOptions {
            open_timeout: Duration::ZERO,
            ..ClientOptions::default()
        },
        ClientOptions {
            max_message_bytes: 0,
            ..ClientOptions::default()
        },
    ] {
        assert!(client().with_options(options).is_err());
    }
    assert!(client().with_backoff(Vec::new()).is_err());
}

#[tokio::test]
async fn refused_and_unreachable() {
    let (url, _peers) = tunnel_server(1).await;
    let client = Client::new(&url, "tok").expect("client");
    let error = within(client.connect()).await.expect_err("refused");
    assert!(error.to_string().contains("403"), "{error}");
    assert!(!client.connected());

    let (dead, port) = listener().await;
    drop(dead);
    let client = Client::new(&format!("ws://127.0.0.1:{port}"), "").expect("client");
    assert!(within(client.connect()).await.is_err());
}

#[tokio::test]
async fn a_silent_upgrade_times_out() {
    let (silent, port) = listener().await;
    let options = ClientOptions {
        open_timeout: Duration::from_millis(100),
        ..ClientOptions::default()
    };
    let client = Client::new(&format!("ws://127.0.0.1:{port}"), "")
        .and_then(|c| c.with_options(options))
        .expect("client");
    assert!(matches!(
        within(client.connect()).await,
        Err(ClientError::Timeout("connect"))
    ));
    drop(silent);
}

#[tokio::test]
async fn a_dead_connection_is_noticed_by_keepalive() {
    let (url, mut peers) = tunnel_server(0).await;
    let options = ClientOptions {
        ping_interval: Duration::from_millis(50),
        ping_timeout: Duration::from_millis(50),
        ..ClientOptions::default()
    };
    let client = Client::new(&url, "")
        .and_then(|c| c.with_options(options))
        .expect("client");
    within(client.connect()).await.expect("connect");
    // Held but never read, so no pong comes back.
    let peer = within(peers.recv()).await.expect("peer");
    assert!(matches!(
        within(client.recv()).await,
        Err(ClientError::Timeout("keepalive"))
    ));
    assert!(!client.connected());
    drop(peer);
}

#[tokio::test]
async fn receive_limits_include_the_whole_tunnel_header() {
    let corpus: Value = serde_json::from_str(include_str!(
        "../../provide-uterm-ts/testdata/tunnelclient_golden.json"
    ))
    .expect("tunnel corpus");
    let rows = corpus["receive_limits"].as_array().expect("receive limits");
    assert_eq!(rows.len(), 2);
    for row in rows {
        let count: usize = serde_json::from_value(row["bytes"].clone()).expect("byte count");
        let (client, mut peer) = connected("").await;
        let send = peer.try_send(vec![0; count]);
        let ((), received) = tokio::join!(within(send), within(client.recv()));
        if row["accepted"].as_bool().expect("acceptance") {
            assert_eq!(received.expect("complete frame").payload.len(), count - 2);
            assert!(client.connected());
        } else {
            assert!(matches!(received, Err(ClientError::Transport(_))));
            assert!(!client.connected());
        }
    }
}

#[tokio::test]
async fn server_close_is_reported_with_its_code() {
    let (client, mut peer) = connected("").await;
    let goodbye = async {
        peer.send(Message::Close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "bye".into(),
        })))
        .await;
        while peer.next().await.is_some() {}
    };
    let ((), received) = within(async { tokio::join!(goodbye, client.recv()) }).await;
    assert!(matches!(
        received,
        Err(ClientError::Closed { code: Some(1000), ref reason }) if reason == "bye"
    ));
}

#[tokio::test]
async fn close_releases_a_waiting_receive() {
    let (client, mut peer) = connected("").await;
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.recv().await }
    });
    tokio::task::yield_now().await;
    let serve_close = async { while peer.next().await.is_some() {} };
    within(async { tokio::join!(client.close(), serve_close) }).await;
    assert!(within(waiting).await.expect("join").is_err());
}

#[tokio::test]
async fn reconnect_loop() {
    let zero = vec![Duration::ZERO; BACKOFF_SCHEDULE.len()];
    // More refusals than schedule entries, so the last delay repeats.
    let rejects = BACKOFF_SCHEDULE.len() + 2;
    let (url, mut peers) = tunnel_server(rejects).await;
    let client = Client::new(&url, "")
        .and_then(|c| c.with_backoff(zero.clone()))
        .expect("client");
    within(client.reconnect_loop(0)).await.expect("reconnect");
    assert!(client.connected());
    assert!(within(peers.recv()).await.is_some());

    let (url, _peers) = tunnel_server(100).await;
    let client = Client::new(&url, "")
        .and_then(|c| c.with_backoff(zero))
        .expect("client");
    assert!(matches!(
        within(client.reconnect_loop(2)).await,
        Err(ClientError::NotConnected)
    ));
    // The real schedule waits before the first attempt, so it can be cancelled.
    let slow = Client::new(&url, "").expect("client");
    let cancelled = tokio::time::timeout(Duration::from_millis(20), slow.reconnect_loop(3)).await;
    assert!(cancelled.is_err());
}

// --- registration ---

async fn api(status: &str, body: &str) -> (String, tokio::task::JoinHandle<(String, Vec<u8>)>) {
    let (listener, port) = listener().await;
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let seen = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let request = read_http(&mut stream).await;
        // The client may give up on an oversized answer part way through.
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest).await;
        request
    });
    (format!("http://127.0.0.1:{port}/"), seen)
}

#[tokio::test]
async fn create_tunnel_posts_and_parses() {
    let body = object(&json!({"tunnel_type": "tcp", "display_name": "d", "local_port": 8}));
    let (server, seen) = api(
        "200 OK",
        r#"{"session_id":"s1","ws_endpoint":"/tunnel/s1","worker_token":"wt","share_url":null,"x":1}"#,
    )
    .await;
    let info = within(create_tunnel(&server, &body, "tok", "uterm-tunnel/1.0"))
        .await
        .expect("tunnel");
    assert_eq!(info.resolved_tunnel_id(), "s1");
    assert_eq!(info.worker_token, "wt");
    assert_eq!(info.share_url, "");
    assert!(!format!("{info:?}").contains("wt\""));
    let (head, sent) = within(seen).await.expect("join");
    let head = head.to_lowercase();
    assert!(head.starts_with("post /api/tunnels http/1.1"), "{head}");
    assert!(head.contains("authorization: bearer tok"), "{head}");
    assert!(head.contains("user-agent: uterm-tunnel/1.0"), "{head}");
    assert_eq!(
        sent,
        br#"{"tunnel_type": "tcp", "display_name": "d", "local_port": 8}"#
    );
    assert_eq!(
        resolve_ws_endpoint(&server, &info.ws_endpoint),
        server.replacen("http", "ws", 1) + "tunnel/s1"
    );
}

#[tokio::test]
async fn registration_answers_have_byte_depth_and_type_limits() {
    let data = std::fs::read_to_string("../../spec/tunnel_registration.json").expect("corpus");
    let rows: Vec<serde_json::Value> = serde_json::from_str(&data).expect("rows");
    assert_eq!(rows.len(), 9);
    for row in rows {
        let count = usize::try_from(row["padding"].as_u64().expect("padding")).expect("size");
        let body = format!(
            "{}{}",
            row["body"].as_str().expect("body"),
            " ".repeat(count)
        );
        let (server, _seen) = api("200 OK", &body).await;
        let response = within(create_tunnel(&server, &Map::new(), "", "ua")).await;
        assert_eq!(response.is_ok(), row["accept"], "{row}");
    }
}

#[tokio::test]
async fn create_tunnel_failures() {
    let body = Map::new();
    let (server, _seen) = api("403 Forbidden", "no\u{1b}[2J way").await;
    let error = within(create_tunnel(&server, &body, "", "ua"))
        .await
        .expect_err("refused");
    assert_eq!(
        error.to_string(),
        "tunnel creation failed (HTTP 403): no[2J way"
    );
    for bad in [
        "not json",
        "[]",
        r#"{"ws_endpoint":4}"#,
        &"x".repeat(70_000),
    ] {
        let (server, _seen) = api("200 OK", bad).await;
        assert!(matches!(
            within(create_tunnel(&server, &body, "", "ua")).await,
            Err(RegisterError::InvalidResponse)
        ));
    }
    assert!(matches!(
        create_tunnel("ftp://x", &body, "", "ua").await,
        Err(RegisterError::InvalidServer)
    ));
    let (dead, port) = listener().await;
    drop(dead);
    let server = format!("http://127.0.0.1:{port}");
    assert!(matches!(
        within(create_tunnel(&server, &body, "", "ua")).await,
        Err(RegisterError::Unreachable(_))
    ));
}

/// A redirect is an answer, and no success. The token is for the server that
/// was named.
#[tokio::test]
async fn nobody_is_followed_to_another_server() {
    let (elsewhere, port) = listener().await;
    let there = format!("http://127.0.0.1:{port}/api/tunnels");
    for status in ["301 Moved", "302 Found", "307 Temporary", "308 Permanent"] {
        let answer = format!("{status}\r\nLocation: {there}");
        let (server, _seen) = api(&answer, "").await;
        let made = within(create_tunnel(&server, &Map::new(), "tok", "ua")).await;
        let refused = made.expect_err("no tunnel").to_string();
        let number = &status.split(' ').next().expect("a number");
        assert_eq!(refused, format!("tunnel creation failed (HTTP {number}): "));

        let (server, _seen) = api(&answer, "").await;
        let url = server.replacen("http", "ws", 1) + "tunnel/t";
        let refused = within(Client::new(&url, "tok").expect("a client").connect()).await;
        let refused = refused.expect_err("no tunnel").to_string();
        assert!(refused.contains(number), "{refused}");
    }
    let nobody = tokio::time::timeout(Duration::from_millis(100), elsewhere.accept()).await;
    assert!(nobody.is_err(), "somebody came");
}

#[test]
fn token_endpoint_and_name_resolution() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("token");
    std::fs::write(&file, "  from-file\n").expect("write");
    let path = file.to_str().expect("utf-8");
    assert_eq!(read_tunnel_token("flag", path), "flag");
    assert_eq!(read_tunnel_token("", path), "from-file");
    assert_eq!(read_tunnel_token("", ""), "");
    assert_eq!(read_tunnel_token("", "/nonexistent/x"), "");
    assert_eq!(read_tunnel_token("", "~/nonexistent-uterm-token"), "");
    assert_eq!(resolve_ws_endpoint("https://h/", "/t"), "wss://h/t");
    assert_eq!(resolve_ws_endpoint("https://h", "wss://o/t"), "wss://o/t");
    assert_eq!(share_display_name("mine"), "mine");
    assert!(share_display_name("").contains('@'));
}

/// Neither a peer that stops reading nor one that is gone can hold a sender,
/// and the client knows afterwards that it has no connection.
#[tokio::test]
async fn a_send_that_cannot_finish_ends_the_connection() {
    for stalled in [true, false] {
        let (url, mut peers) = tunnel_server(0).await;
        let client = Client::new(&url, "")
            .and_then(|client| {
                client.with_options(ClientOptions {
                    write_timeout: Duration::from_millis(200),
                    ..ClientOptions::default()
                })
            })
            .expect("client");
        within(client.connect()).await.expect("connect");
        let mut peer = Some(within(peers.recv()).await.expect("peer"));
        if !stalled {
            peer = None;
        }
        let error = within(async {
            loop {
                if let Err(error) = client.send_raw(vec![0; 1 << 20]).await {
                    return error;
                }
            }
        })
        .await;
        match error {
            ClientError::Timeout("send") => assert!(stalled),
            ClientError::Transport(_) => assert!(!stalled),
            other => panic!("{other:?}"),
        }
        assert!(!client.connected());
        assert!(matches!(
            client.send_raw(vec![0]).await,
            Err(ClientError::NotConnected)
        ));
        drop(peer);
    }
}

/// `wss` is TLS or nothing: a server that speaks plainly is not talked to.
#[tokio::test]
async fn a_secure_url_is_never_downgraded() {
    let (url, mut peers) = tunnel_server(0).await;
    let client = Client::new(&url.replacen("ws:", "wss:", 1), "tok").expect("client");
    within(client.connect()).await.expect_err("no TLS there");
    assert!(!client.connected());
    assert!(peers.try_recv().is_err());
}

/// The connection vanishing without a close is an error, not silence.
#[tokio::test]
async fn a_dropped_connection_is_reported() {
    let (client, peer) = connected("").await;
    drop(peer);
    let error = within(client.recv()).await.expect_err("gone");
    assert!(
        matches!(error, ClientError::Transport(_) | ClientError::NotConnected),
        "{error:?}"
    );
    assert!(!client.connected());
}
