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
        serve_forward(listener, &client, FORWARD_LINGER, async {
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

/// A client whose turn has not come, or is over, gets nothing that was for
/// another.
#[tokio::test]
async fn a_connection_gets_nothing_that_came_late_for_the_one_before() {
    let (client, mut peer) = connected("").await;
    let (listener, port) = listener().await;
    let linger = Duration::from_millis(100);
    let server = tokio::spawn(async move {
        serve_forward(listener, &client, linger, std::future::pending()).await
    });
    let to = |data: &[u8], flags| encode_frame(CHANNEL_TCP, data, flags);
    let connect = || TcpStream::connect(("127.0.0.1", port));
    let mut first = connect().await.expect("connect");
    first.write_all(b"1").await.expect("write");
    assert_eq!(peer.frame().await.payload, b"1");
    // It says its last, and the far end nothing at all.
    first.shutdown().await.expect("shutdown");
    assert!(peer.frame().await.is_eof());
    let mut rest = Vec::new();
    within(first.read_to_end(&mut rest)).await.expect("read");
    assert_eq!(rest, b"");
    // Now it does. A message without a header ends nothing.
    for late in [to(b"late", FLAG_DATA), vec![1], to(b"", FLAG_EOF)] {
        peer.send_bytes(late).await;
    }
    peer.is_heard().await;
    let mut second = connect().await.expect("connect");
    second.write_all(b"2").await.expect("write");
    assert_eq!(peer.frame().await.payload, b"2");
    peer.send_bytes(to(b"two", FLAG_DATA)).await;
    peer.send_bytes(to(b"", FLAG_EOF)).await;
    let mut answer = Vec::new();
    within(second.read_to_end(&mut answer)).await.expect("read");
    assert_eq!(answer, b"two");
    assert!(!server.is_finished());
    server.abort();
    assert_eq!(FORWARD_LINGER, Duration::from_secs(5));
}

/// The end of the tunnel is noticed whether anybody is connected or not.
#[tokio::test]
async fn a_lost_tunnel_ends_the_port_and_its_connection() {
    for connects in [true, false] {
        let (client, mut peer) = connected("").await;
        let (listener, port) = listener().await;
        let server = tokio::spawn(async move {
            serve_forward(listener, &client, FORWARD_LINGER, std::future::pending()).await
        });
        let mut local = None;
        if connects {
            let mut stream = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");
            stream.write_all(b"x").await.expect("write");
            assert_eq!(peer.frame().await.payload, b"x");
            local = Some(stream);
        }
        drop(peer);
        let ended = within(server).await.expect("join");
        assert!(matches!(ended, Err(ForwardError::Lost(_))), "{ended:?}");
        if let Some(mut local) = local {
            let mut rest = Vec::new();
            within(local.read_to_end(&mut rest)).await.expect("read");
        }
    }
}
