// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sessions over the real transports, against in-test servers.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use provide_uterm::termsession::{
    connect_telnet, connect_ws, new_telnet_session, new_ws_session, TelnetOptions,
    TransportSession, WsSessionOptions,
};
use provide_uterm::transports::{CloseInitiator, TransportError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

const SOON: Duration = Duration::from_secs(20);

async fn shows(session: &TransportSession, text: &str) {
    let waiting = async {
        loop {
            let seq = session.screen_change_seq();
            if session.snapshot().screen.contains(text) {
                return;
            }
            session.wait_for_screen_change(SOON, Some(seq)).await;
        }
    };
    let waited = tokio::time::timeout(SOON, waiting).await;
    waited.unwrap_or_else(|_| panic!("never {text:?} in {:?}", session.snapshot().screen));
}

async fn ends(session: &TransportSession) {
    let waiting = async {
        while session.is_connected() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(SOON, waiting).await.expect("no end");
}

async fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// A port nothing listens on.
async fn closed_port() -> u16 {
    listen().await.1
}

#[tokio::test]
async fn a_telnet_session_talks_to_a_server() {
    let (listener, port) = listen().await;
    let options = TelnetOptions {
        cols: 40,
        rows: 5,
        ..TelnetOptions::default()
    };
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        peer.write_all(b"\xc9\xcd\xbb\r\nlogin: ").await.unwrap();
        // What the client negotiates comes first; the name ends the line.
        let mut heard = Vec::new();
        while !heard.ends_with(b"guest\r") {
            heard.push(peer.read_u8().await.unwrap());
        }
        peer.write_all(b"guest").await.unwrap();
    });
    let session = connect_telnet("127.0.0.1", port, &options).await.unwrap();
    shows(&session, "login:").await;
    assert!(session.snapshot().screen.starts_with("╔═╗"));
    session.send("guest\r").await.unwrap();
    shows(&session, "guest").await;
    server.await.unwrap();
    ends(&session).await;
    let close = session.close_info().unwrap();
    assert_eq!(close.initiator, CloseInitiator::Remote);
    session.close().await.unwrap();
}

#[tokio::test]
async fn a_websocket_session_talks_to_a_server() {
    let (listener, port) = listen().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut peer = tokio_tungstenite::accept_async(stream).await.unwrap();
        peer.send(Message::text("welcome> ")).await.unwrap();
        while let Some(Ok(message)) = peer.next().await {
            if message.is_text() {
                peer.send(message).await.unwrap();
            }
        }
    });
    let url = format!("ws://127.0.0.1:{port}/term");
    let session = connect_ws(&url, &WsSessionOptions::default())
        .await
        .unwrap();
    shows(&session, "welcome>").await;
    session.send("ping").await.unwrap();
    shows(&session, "ping").await;
    session.close().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn a_refused_connection_is_an_error() {
    let port = closed_port().await;
    let url = format!("ws://127.0.0.1:{port}/nope");
    connect_ws(&url, &WsSessionOptions::default())
        .await
        .expect_err("refused");
    connect_telnet("127.0.0.1", port, &TelnetOptions::default())
        .await
        .expect_err("refused");
}

#[tokio::test]
async fn a_bad_size_or_url_is_refused() {
    let (cols, telnet) = (0, TelnetOptions::default());
    assert!(new_telnet_session("h", 1, &TelnetOptions { cols, ..telnet }).is_err());
    let options = WsSessionOptions {
        rows: 5000,
        ..WsSessionOptions::default()
    };
    assert!(new_ws_session("ws://h", &options).is_err());
    let with_password = "ws://user:pw@h/"; // pragma: allowlist secret
    for url in ["", "http://h/", with_password] {
        let error = connect_ws(url, &WsSessionOptions::default())
            .await
            .expect_err(url);
        assert!(matches!(error, TransportError::InvalidParameter { .. }));
    }
}
