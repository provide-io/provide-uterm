// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The remote connectors, built by name and connected to in-test servers.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use provide_uterm::connectors::{build, Connector, ConnectorError};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{key::safe_rng, Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Pty};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::Message;

const SOON: Duration = Duration::from_secs(20);

async fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

fn connector(kind: &str, config: &Value) -> Box<dyn Connector> {
    build("live", "Live", kind, config.as_object().unwrap()).unwrap()
}

async fn shows(connector: &dyn Connector, text: &str) {
    let session = connector.session().unwrap();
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

#[tokio::test]
async fn telnet() {
    let (listener, port) = listen().await;
    let server = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        peer.write_all(b"WELCOME \xcd\r\n").await.unwrap();
        let mut heard = Vec::new();
        while !heard.ends_with(b"na\x8bve\r\n") {
            heard.push(peer.read_u8().await.unwrap());
        }
        peer.write_all(b"heard").await.unwrap();
        // Until the client hangs up.
        let _ = peer.read_to_end(&mut heard).await;
    });
    let connector = connector("telnet", &json!({"host": "127.0.0.1", "port": port}));
    connector.start().await.unwrap();
    shows(&*connector, "WELCOME ═").await;
    connector.handle_input("naïve\r\n").await.unwrap();
    shows(&*connector, "heard").await;
    assert_ne!(connector.events().len(), 0);
    connector.stop().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn internal_targets_are_refused_when_told_to() {
    let (listener, port) = listen().await;
    let config = json!({
        "host": "localhost", "port": port, "block_private_connector_targets": true,
    });
    let connector = connector("telnet", &config);
    let error = connector.start().await.expect_err("internal");
    assert!(matches!(error, ConnectorError::Blocked(_)), "{error:?}");
    let quiet = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
    assert!(quiet.is_err(), "it was dialed");
}

#[tokio::test]
// Reason: tungstenite fixes the callback's error type.
#[allow(clippy::result_large_err)]
async fn websocket() {
    let (listener, port) = listen().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut asked = (String::new(), String::new());
        let look = |request: &Request, reply: Response| -> Result<Response, ErrorResponse> {
            let authorization = request.headers().get("authorization").unwrap();
            asked = (
                request.uri().to_string(),
                authorization.to_str().unwrap().to_owned(),
            );
            Ok(reply)
        };
        let mut peer = tokio_tungstenite::accept_hdr_async(stream, look)
            .await
            .unwrap();
        while let Some(Ok(message)) = peer.next().await {
            if message.is_text() {
                peer.send(message).await.unwrap();
            }
        }
        // Said by the client before it closes.
        let _ = peer.send(Message::Close(None)).await;
        asked
    });
    let url = format!("WS://guest:hunter2@127.0.0.1:{port}/t?token=x"); // pragma: allowlist secret
    let connector = connector("websocket", &json!({ "url": url }));
    connector.start().await.unwrap();
    connector.handle_input("ws-hello").await.unwrap();
    shows(&*connector, "ws-hello").await;
    let analysis = connector.analysis();
    assert!(analysis.contains("connected: True") && !analysis.contains("hunter2"));
    connector.stop().await.unwrap();
    let (uri, authorization) = server.await.unwrap();
    assert_eq!(uri, "/t?token=x");
    // `guest:hunter2`
    assert_eq!(authorization, "Basic Z3Vlc3Q6aHVudGVyMg=="); // pragma: allowlist secret
}

/// Lets one key in and echoes.
struct Echo(PublicKey);

impl server::Handler for Echo {
    type Error = russh::Error;

    fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> {
        let known = user == "ada" && key.public_key.key_data() == self.0.key_data();
        std::future::ready(Ok(if known { Auth::Accept } else { Auth::reject() }))
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    // Without an answer the client would wait for one.
    fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(session.channel_success(channel))
    }

    fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(
            session
                .channel_success(channel)
                .and_then(|()| session.data(channel, &b"shell> "[..])),
        )
    }

    fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(session.data(channel, data.to_vec()))
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

#[tokio::test]
async fn ssh() {
    let (host_key, login) = (new_key(), new_key());
    let (listener, port) = listen().await;
    let known = format!(
        "[127.0.0.1]:{port} {}\n",
        host_key.public_key().to_openssh().unwrap()
    );
    let mut config = server::Config::default();
    config.keys = vec![host_key];
    config.auth_rejection_time = Duration::ZERO;
    let config = Arc::new(config);
    let allowed = login.public_key().clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let handler = Echo(allowed.clone());
            // A client that rejects the host key fails the handshake.
            if let Ok(session) = server::run_stream(Arc::clone(&config), stream, handler).await {
                tokio::spawn(session);
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(&known_hosts, known).unwrap();
    let mut config = json!({
        "host": "127.0.0.1", "port": port, "username": "ada", "known_hosts": known_hosts,
        "client_key_data": login.to_openssh(LineEnding::LF).unwrap().to_string(),
    });
    let trusted = connector("ssh", &config);
    trusted.start().await.unwrap();
    shows(&*trusted, "shell>").await;
    trusted.handle_input("ls -la").await.unwrap();
    shows(&*trusted, "ls -la").await;
    trusted.stop().await.unwrap();

    // Another host's key.
    let other = new_key().public_key().to_openssh().unwrap();
    std::fs::write(&known_hosts, format!("[127.0.0.1]:{port} {other}\n")).unwrap();
    connector("ssh", &config)
        .start()
        .await
        .expect_err("not that host");

    // Another login's key.
    config["client_key_data"] = json!(new_key().to_openssh(LineEnding::LF).unwrap().to_string());
    config["known_hosts"] = Value::Null;
    config["insecure_no_host_check"] = json!(true);
    let refused = connector("ssh", &config);
    refused.start().await.expect_err("not that user");
    assert!(!refused.is_connected());
}

#[tokio::test]
async fn a_refused_connection_is_an_error() {
    let port = listen().await.1;
    for (kind, config) in [
        ("telnet", json!({"port": port})),
        (
            "websocket",
            json!({"url": format!("ws://127.0.0.1:{port}/")}),
        ),
        (
            "ssh",
            json!({"port": port, "password": "x", "insecure_no_host_check": true}),
        ),
    ] {
        let connector = connector(kind, &config);
        connector.start().await.expect_err(kind);
        assert!(!connector.is_connected());
    }
}
