// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The telnet gateway between a raw TCP client and an in-test upstream: the Go
//! port's live tests, and the limits.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod gateway_support;

use std::net::SocketAddr;
use std::time::Duration;

use gateway_support::*;
use provide_uterm::colors::ColorMode;
use provide_uterm::gateway::*;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;

const START: &[u8] = &[255, 253, 24, 255, 253, 39];
/// WILL TTYPE; TTYPE IS xterm-256color; an empty NEW-ENVIRON IS.
const XTERM_256: &[u8] = b"\xff\xfb\x18\xff\xfa\x18\0xterm-256color\xff\xf0\xff\xfa\x27\0\xff\xf0";
const ASK_TTYPE: &[u8] = &[255, 250, 24, 1, 255, 240];
const RECONNECTING: &[u8] = b"\x1b7\x1b[999;1H\x1b[2;36m* reconnecting...\x1b[0m\x1b8";

struct Running {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    served: JoinHandle<Result<(), GatewayError>>,
}

impl Running {
    async fn client(&self) -> TcpStream {
        TcpStream::connect(self.address).await.unwrap()
    }
}

/// Starts a gateway that does not negotiate and reconnects at once, `change`d.
async fn start(url: &str, change: impl FnOnce(&mut TelnetGatewayOptions)) -> Running {
    let mut options = TelnetGatewayOptions {
        iac_negotiate: false,
        ..TelnetGatewayOptions::default()
    };
    options.upstream.reconnect_delay = Duration::ZERO;
    change(&mut options);
    let gateway = TelnetWsGateway::new(url, options).unwrap();
    let listener = gateway.start("127.0.0.1", 0).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let served = tokio::spawn(async move {
        let shutdown = async {
            // A dropped sender must not stop the gateway.
            if stopped.await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        gateway.serve(listener, shutdown).await
    });
    Running {
        address,
        stop: Some(stop),
        served,
    }
}

#[tokio::test]
async fn pumps_both_ways() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    assert_eq!(peer.target, "/ws");
    peer.hello().await;
    // Every byte value goes up; the one that telnet doubles comes out single.
    let typed: Vec<u8> = (0..=255).collect();
    client.write_all(&typed).await.unwrap();
    client.write_all(&[255]).await.unwrap();
    peer.expect(&typed).await;
    peer.send(b"one\ntwo\x7f\xe9").await;
    assert_eq!(
        read_until(&mut client, b"\xe9").await,
        b"one\r\ntwo\x7f\xe9"
    );
    peer.send_message(Message::binary(b"BIN\n".to_vec())).await;
    assert_eq!(read_until(&mut client, b"\n").await, b"BIN\r\n");
}

#[tokio::test]
async fn converts_text_and_colors() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| {
        o.upstream.color_mode = ColorMode::Mode16;
        o.upstream.text_encoding = TextEncoding::Cp437;
        o.upstream.advertise_redirect = false;
    })
    .await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    // No hello, so input is the first thing there is.
    client.write_all(b"hi").await.unwrap();
    peer.expect(b"hi").await;
    peer.send_message(Message::text("\u{2580}\x1b[38;2;255;0;0mred"))
        .await;
    let got = read_until(&mut client, b"red").await;
    assert_eq!(got, b"\xdf\x1b[31mred");
}

#[tokio::test]
async fn negotiates_the_palette() {
    let mut upstream = Upstream::start().await;
    let url = format!("{}?x=1", upstream.url);
    let gateway = start(&url, |o| {
        o.iac_negotiate = true;
        o.iac_negotiate_timeout = SOON;
    })
    .await;
    let mut client = gateway.client().await;
    assert_eq!(read_until(&mut client, START).await, START);
    // What is typed too early is not lost.
    client
        .write_all(&[b"ear", XTERM_256, b"ly"].concat())
        .await
        .unwrap();
    let mut peer = upstream.peer().await;
    assert_eq!(peer.target, "/ws?x=1&colormode=256");
    peer.hello().await;
    peer.expect(b"early").await;
    assert_eq!(read_until(&mut client, ASK_TTYPE).await, ASK_TTYPE);
    // Late offers are answered while the session runs.
    client.write_all(&[255, 251, 24]).await.unwrap();
    assert_eq!(read_until(&mut client, ASK_TTYPE).await, ASK_TTYPE);
    // An interrupt arrives as Ctrl-C.
    client.write_all(&[255, 244]).await.unwrap();
    peer.expect(&[3]).await;
}

#[tokio::test]
async fn a_silent_client_is_not_waited_for() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| {
        o.iac_negotiate = true;
        o.iac_negotiate_timeout = Duration::from_millis(1);
    })
    .await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    assert_eq!(peer.target, "/ws");
    peer.hello().await;
    client.write_all(b"hi").await.unwrap();
    peer.expect(b"hi").await;
    // Its answers still count as telnet, not as input.
    client.write_all(XTERM_256).await.unwrap();
    client.write_all(b"!").await.unwrap();
    peer.expect(b"!").await;
}

#[tokio::test]
async fn a_client_that_leaves_while_negotiating() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| {
        o.iac_negotiate = true;
        o.iac_negotiate_timeout = SOON;
        o.limits.max_connections = 1;
    })
    .await;
    let mut client = gateway.client().await;
    read_until(&mut client, START).await;
    client.shutdown().await.unwrap();
    read_to_hangup(&mut client).await;
    // Its slot is free again; nothing went upstream for it.
    let mut next = loop {
        let mut next = gateway.client().await;
        next.write_all(XTERM_256).await.unwrap_or_default();
        let mut first = [0; 1];
        if next.peek(&mut first).await.is_ok_and(|n| n > 0) {
            break next;
        }
    };
    upstream.peer().await.hello().await;
    read_until(&mut next, START).await;
}

#[tokio::test]
async fn an_unreachable_upstream_ends_the_session() {
    // A port nobody listens on any more.
    let probe = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("ws://{}/ws", probe.local_addr().unwrap());
    drop(probe);
    let gateway = start(&url, |o| o.upstream.max_reconnects = 1).await;
    let mut client = gateway.client().await;
    assert_eq!(read_to_hangup(&mut client).await, RECONNECTING);
}

#[tokio::test]
async fn a_deliberate_close_ends_the_session() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send(b"goodbye").await;
    peer.close(CloseCode::Normal).await;
    assert_eq!(read_to_hangup(&mut client).await, b"goodbye");
}

#[tokio::test]
async fn reconnects_and_resumes() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send_control(json!({"type": "session_token", "token": "tok-1", "player_id": 9}))
        .await;
    peer.send(b"x").await;
    read_until(&mut client, b"x").await;
    peer.close(CloseCode::Restart).await;
    assert_eq!(read_until(&mut client, RECONNECTING).await, RECONNECTING);

    let mut peer = upstream.peer().await;
    let want = json!({"type": "resume", "token": "tok-1", "player_id": 9});
    assert_eq!(Value::Object(peer.control().await), want);
    peer.hello().await;
    peer.send_control(json!({"type": "resume_ok"})).await;
    let resumed = b"\r\n[Session resumed]\r\n";
    assert_eq!(read_until(&mut client, resumed).await, resumed);
    client.write_all(b"on").await.unwrap();
    peer.expect(b"on").await;

    // A token that is refused is not offered again.
    peer.send_control(json!({"type": "resume_failed"})).await;
    peer.send(b"y").await;
    read_until(&mut client, b"y").await;
    peer.drop_connection();
    upstream.peer().await.hello().await;
}

#[tokio::test]
async fn keeps_the_token_across_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/token.json");
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| o.token_file = Some(path.clone())).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send_control(json!({"type": "session_token", "token": "kept"}))
        .await;
    peer.send(b"x").await;
    read_until(&mut client, b"x").await;
    drop(client);
    peer.expect_hangup().await;

    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    assert_eq!(peer.control().await["token"], "kept");
    peer.hello().await;
    peer.send_control(json!({"type": "resume_failed"})).await;
    peer.send(b"x").await;
    read_until(&mut client, b"x").await;
    assert!(!path.exists());
}

#[tokio::test]
async fn follows_a_redirect() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send_control(json!({"type": "redirect", "path": "/game?room=5"}))
        .await;
    peer.expect_hangup().await;
    let mut peer = upstream.peer().await;
    assert_eq!(peer.target, "/game?room=5");
    peer.hello().await;
    client.write_all(b"go").await.unwrap();
    peer.expect(b"go").await;
    peer.send(b"ok").await;
    assert_eq!(read_until(&mut client, b"ok").await, b"ok");

    peer.send_control(json!({"type": "redirect", "path": "//evil.example/"}))
        .await;
    assert_eq!(read_to_hangup(&mut client).await, b"");
}

#[tokio::test]
async fn a_malformed_message_is_skipped() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send_message(Message::text("\u{10}\u{2}00000002:{{"))
        .await;
    peer.send(b"still here").await;
    assert_eq!(read_until(&mut client, b"here").await, b"still here");
}

#[tokio::test]
async fn an_oversized_message_ends_the_websocket() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| o.limits.max_message_bytes = 1000).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send(&[b'x'; 2000]).await;
    let got = read_until(&mut client, RECONNECTING).await;
    assert_eq!(got, RECONNECTING, "none of it reaches the client");
    upstream.peer().await.hello().await;
}

#[tokio::test]
async fn a_client_that_leaves_ends_the_websocket() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    client.write_all(b"last").await.unwrap();
    drop(client);
    peer.expect(b"last").await;
    peer.expect_hangup().await;
}

#[tokio::test]
async fn an_idle_session_ends() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| {
        o.limits.idle_timeout = Duration::from_millis(200);
    })
    .await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    assert_eq!(read_to_hangup(&mut client).await, b"");
    peer.expect_hangup().await;
}

#[tokio::test]
async fn too_many_connections_are_refused() {
    for per_ip in [true, false] {
        let mut upstream = Upstream::start().await;
        let gateway = start(&upstream.url, |o| {
            if per_ip {
                o.limits.max_connections_per_ip = 1;
            } else {
                o.limits.max_connections = 1;
            }
        })
        .await;
        let mut first = gateway.client().await;
        let mut peer = upstream.peer().await;
        peer.hello().await;
        let mut second = gateway.client().await;
        assert_eq!(read_to_hangup(&mut second).await, b"");
        first.write_all(b"unaffected").await.unwrap();
        peer.expect(b"unaffected").await;
    }
}

#[tokio::test]
async fn shutdown_ends_every_session() {
    let mut upstream = Upstream::start().await;
    let mut gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    gateway.stop.take().unwrap().send(()).unwrap();
    soon("serve", gateway.served).await.unwrap().unwrap();
    read_to_hangup(&mut client).await;
    peer.expect_hangup().await;
    assert!(TcpStream::connect(gateway.address).await.is_err());
}

#[tokio::test]
async fn trusts_a_private_ca() {
    let (mut upstream, pem) = Upstream::start_tls().await;
    let gateway = start(&upstream.url, |o| o.upstream.extra_roots_pem = pem).await;
    let mut client = gateway.client().await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    client.write_all(b"tls").await.unwrap();
    peer.expect(b"tls").await;

    // Without it the certificate is refused.
    let strict = start(&upstream.url, |o| o.upstream.max_reconnects = 0).await;
    let mut client = strict.client().await;
    assert_eq!(read_to_hangup(&mut client).await, b"");
}

#[tokio::test]
async fn only_loopback_by_default() {
    let url = "ws://upstream.invalid/ws";
    let closed = TelnetWsGateway::new(url, TelnetGatewayOptions::default()).unwrap();
    for host in ["0.0.0.0", "::", "192.0.2.1", ""] {
        let error = closed.start(host, 0).await.unwrap_err().to_string();
        assert_eq!(
            error,
            "refusing to start an unauthenticated telnet gateway on a non-loopback bind \
             address; set allow_unauthenticated only when this listener is protected by \
             another access-control layer",
            "{host}"
        );
    }
    assert!(closed.start("localhost", 0).await.is_ok());
    let open = TelnetGatewayOptions {
        allow_unauthenticated: true,
        ..TelnetGatewayOptions::default()
    };
    let open = TelnetWsGateway::new(url, open).unwrap();
    let listener = open.start("0.0.0.0", 0).await.unwrap();
    let taken = listener.local_addr().unwrap().port();
    let error = open.start("0.0.0.0", taken).await.unwrap_err();
    assert!(matches!(error, GatewayError::Bind { .. }), "{error}");
}
