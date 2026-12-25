// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The TCP forwarder over real sockets (the Go port's `tunnel_test.go`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod tunnelclient_support;

use std::time::Duration;

use provide_uterm::tunnelclient::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tunnelclient_support::*;

#[tokio::test]
async fn relays_both_ways_including_after_a_half_close() {
    let (client, mut peer) = connected("").await;
    let (listener, port) = listener().await;
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        serve_forward(listener, &client, async {
            let _ = stopped.await;
        })
        .await
    });

    let mut local = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    local.write_all(b"ping").await.expect("write");
    let frame = peer.frame().await;
    assert_eq!(
        (frame.channel, frame.payload.as_slice()),
        (CHANNEL_TCP, &b"ping"[..])
    );
    // Frames on other channels are not the connection's.
    peer.send_bytes(encode_frame(CHANNEL_DATA, b"noise", FLAG_DATA))
        .await;
    local.shutdown().await.expect("shutdown");
    assert!(peer.frame().await.is_eof());
    // The answer still arrives after the request side has ended.
    peer.send_bytes(encode_frame(CHANNEL_TCP, b"pong", FLAG_DATA))
        .await;
    peer.send_bytes(encode_frame(CHANNEL_TCP, b"", FLAG_EOF))
        .await;
    let mut answer = Vec::new();
    within(local.read_to_end(&mut answer)).await.expect("read");
    assert_eq!(answer, b"pong");

    let _ = stop.send(());
    within(server).await.expect("join").expect("serve");
}

#[tokio::test]
async fn a_silent_remote_does_not_hold_a_finished_connection() {
    let (client, mut peer) = connected("").await;
    let (listener, port) = listener().await;
    let relay = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        forward_connection(stream, &client, Duration::from_millis(100)).await;
    });
    let mut local = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    local.shutdown().await.expect("shutdown");
    assert!(peer.frame().await.is_eof());
    within(relay).await.expect("join");
    assert_eq!(FORWARD_LINGER, Duration::from_secs(5));
}

#[tokio::test]
async fn a_lost_tunnel_closes_the_local_connection() {
    let (client, peer) = connected("").await;
    let (listener, port) = listener().await;
    let relay = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        forward_connection(stream, &client, FORWARD_LINGER).await;
    });
    let mut local = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    drop(peer);
    let mut rest = Vec::new();
    within(local.read_to_end(&mut rest)).await.expect("read");
    within(relay).await.expect("join");
}
