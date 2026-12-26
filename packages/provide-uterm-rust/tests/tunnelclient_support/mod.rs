// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A scripted tunnel server and a minimal HTTP peer, on ephemeral loopback
//! ports.

// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub, clippy::expect_used)]

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use provide_uterm::tunnelclient::{Client, Frame};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub const WAIT: Duration = Duration::from_secs(10);

pub async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(WAIT, future).await.expect("in time")
}

pub async fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    (listener, port)
}

/// One accepted tunnel connection, driven by the test.
pub struct Peer {
    pub authorization: Option<String>,
    socket: WebSocketStream<TcpStream>,
}

impl Peer {
    pub async fn next(&mut self) -> Option<Message> {
        loop {
            match within(self.socket.next()).await? {
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                Ok(message) => return Some(message),
                Err(_) => return None,
            }
        }
    }

    pub async fn bytes(&mut self) -> Vec<u8> {
        match self.next().await.expect("message") {
            Message::Binary(data) => data.into(),
            other => panic!("expected binary, got {other:?}"),
        }
    }

    pub async fn frame(&mut self) -> Frame {
        provide_uterm::tunnelclient::decode_frame(&self.bytes().await).expect("frame")
    }

    /// Sends to a peer that may have hung up already.
    pub async fn try_send(&mut self, data: Vec<u8>) {
        let _ = within(self.socket.send(Message::Binary(data.into()))).await;
    }

    pub async fn send(&mut self, message: Message) {
        within(self.socket.send(message)).await.expect("send");
    }

    /// Returns once the client has read what was sent before.
    pub async fn is_heard(&mut self) {
        self.send(Message::Ping(Vec::new().into())).await;
        loop {
            match within(self.socket.next()).await {
                Some(Ok(Message::Pong(_))) => return,
                Some(Ok(Message::Ping(_))) => {}
                other => panic!("expected an answer, got {other:?}"),
            }
        }
    }

    pub async fn send_bytes(&mut self, data: Vec<u8>) {
        self.send(Message::Binary(data.into())).await;
    }
}

/// Accepts upgrades, refusing the first `rejects` with 403, and hands each
/// connection to the test.
pub async fn tunnel_server(rejects: usize) -> (String, mpsc::UnboundedReceiver<Peer>) {
    let (listener, port) = listener().await;
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut seen = 0;
        while let Ok((stream, _)) = listener.accept().await {
            let refuse = seen < rejects;
            seen += 1;
            let mut authorization = None;
            // The callback's error type is tungstenite's.
            #[allow(clippy::result_large_err)]
            let callback = |request: &Request, response: Response| {
                authorization = request
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                if refuse {
                    let mut error = ErrorResponse::new(None);
                    *error.status_mut() = 403.try_into().expect("status");
                    Err(error)
                } else {
                    Ok(response)
                }
            };
            if let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await {
                let _ = tx.send(Peer {
                    authorization,
                    socket,
                });
            }
        }
    });
    (format!("ws://127.0.0.1:{port}/tunnel"), rx)
}

/// A connected client and the server's end of it.
pub async fn connected(token: &str) -> (Arc<Client>, Peer) {
    let (url, mut peers) = tunnel_server(0).await;
    let client = Client::new(&url, token).expect("client");
    within(client.connect()).await.expect("connect");
    let peer = within(peers.recv()).await.expect("peer");
    (Arc::new(client), peer)
}

/// Reads an HTTP message: the head and the `content-length` body.
pub async fn read_http(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).into_owned();
            let length = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                return (head, data[end + 4..end + 4 + length].to_vec());
            }
        }
        let n = within(stream.read(&mut buf)).await.expect("read");
        assert!(n > 0, "connection closed mid-message");
        data.extend_from_slice(&buf[..n]);
    }
}

/// An origin server answering every request with `response`; the requests it
/// saw are reported.
pub async fn origin(
    response: impl Into<Vec<u8>>,
) -> (u16, mpsc::UnboundedReceiver<(String, Vec<u8>)>) {
    let response = response.into();
    let (listener, port) = listener().await;
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = tx.send(read_http(&mut stream).await);
            let _ = stream.write_all(&response).await;
            let _ = stream.shutdown().await;
        }
    });
    (port, rx)
}

/// Sends a raw request and returns the whole response.
pub async fn roundtrip(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut out = Vec::new();
    within(stream.read_to_end(&mut out)).await.expect("read");
    String::from_utf8_lossy(&out).into_owned()
}
