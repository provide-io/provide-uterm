// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! WebSocket connections: who gets one, and how it behaves.

#![cfg(test)]

mod server_support;

use std::time::{Duration, Instant};

use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use provide_uterm::server::{AppState, AuthPrincipal, RouteGroup, WsUpgrade};
use provide_uterm::serverconfig::UtermServerConfig;
use serde_json::json;
use server_support::{config, golden, object, token, within, TestServer, WORKER_TOKEN};
use tokio_tungstenite::tungstenite::protocol::{frame::coding::CloseCode, CloseFrame};
use tokio_tungstenite::tungstenite::Message;

fn probes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
        .websocket("/t/echo", get(echo))
        .websocket("/t/stuck", get(stuck))
        .websocket("/t/panic", get(panics))
}

/// Says who is there, then repeats what it hears until told `close`.
async fn echo(principal: AuthPrincipal, upgrade: WsUpgrade) -> Response {
    upgrade.accept(move |sender, mut reader| async move {
        let _ = sender.send_text(&principal.subject_id).await;
        while let Some(message) = reader.next().await {
            let text = message.into_channel_text();
            if text == "close" {
                return reader.close(4001, &"ü".repeat(100)).await;
            }
            let _ = sender.send_text(&text).await;
        }
    })
}

/// Reads nothing until the server stops.
async fn stuck(State(state): State<AppState>, upgrade: WsUpgrade) -> Response {
    upgrade.accept(move |_, _| async move { state.stopping().await })
}

async fn panics(upgrade: WsUpgrade) -> Response {
    upgrade.accept(|_, _| async { panic!("handler") })
}

async fn start(config: UtermServerConfig) -> TestServer {
    TestServer::start_with(config, |builder| builder.routes(probes)).await
}

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn text(socket: &mut Socket) -> String {
    match within(socket.next()).await {
        Some(Ok(Message::Text(text))) => text.to_string(),
        other => panic!("expected text, got {other:?}"),
    }
}

/// The role in the `hello` a browser gets.
async fn role_of(socket: &mut Socket) -> String {
    let hello = text(socket).await;
    let hello = hello.split_once(':').unwrap().1;
    let hello: serde_json::Value = serde_json::from_str(hello).unwrap();
    assert_eq!(hello["type"], "hello");
    hello["role"].as_str().unwrap().to_owned()
}

async fn closed(socket: &mut Socket) -> Option<(u16, String)> {
    loop {
        match within(socket.next()).await {
            Some(Ok(Message::Close(frame))) => {
                return frame.map(|frame| (frame.code.into(), frame.reason.to_string()));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return None,
        }
    }
}

#[tokio::test]
async fn handshakes_are_authenticated() {
    let server = start(config()).await;
    let (status, body) = server.websocket("/t/echo", "").await.unwrap_err();
    assert_eq!(
        (status, body.as_str()),
        (401, r#"{"detail":"authentication required"}"#)
    );
    let headers = [
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Version", "13"),
        ("Sec-WebSocket-Key", "AAAAAAAAAAAAAAAAAAAAAA=="),
    ];
    let reply = server.raw("GET", "/t/echo", &headers, "").await;
    assert_eq!(reply.header("www-authenticate"), Some("Bearer"));
    let metrics = &server.server.state().metrics;
    assert_eq!(metrics.get("auth_failures_ws_total"), 2);
    assert_eq!(metrics.get("auth_failures_http_total"), 0);
    // Handshakes are not HTTP requests to the counters.
    assert_eq!(metrics.get("http_requests_total"), 0);

    let mut socket = server
        .websocket("/t/echo", &server.tokens.viewer)
        .await
        .unwrap();
    assert_eq!(text(&mut socket).await, "view1");
    server.stop().await;
}

/// To anything but a handshake the path does not exist.
#[tokio::test]
async fn plain_requests_find_nothing() {
    let server = start(config()).await;
    for method in ["GET", "POST", "HEAD"] {
        let reply = server
            .send(method, "/t/echo", &server.tokens.admin, None)
            .await;
        assert_eq!(reply.status, 404, "{method}");
        assert_eq!(reply.header("allow"), None);
    }
    server.stop().await;
}

#[tokio::test]
async fn incomplete_handshakes() {
    let server = start(config()).await;
    let bearer = format!("Bearer {}", server.tokens.admin);
    let all = [
        ("Authorization", bearer.as_str()),
        ("Upgrade", "WebSocket"),
        ("Connection", "keep-alive, Upgrade"),
        ("Sec-WebSocket-Version", "13"),
        ("Sec-WebSocket-Key", "AAAAAAAAAAAAAAAAAAAAAA=="),
    ];
    for (without, status) in [(2, 400), (3, 426), (4, 400)] {
        let mut headers = all.to_vec();
        headers.remove(without);
        let reply = server.raw("GET", "/t/echo", &headers, "").await;
        // The client helper's own `Connection: close` stands in for the first.
        assert_eq!(reply.status, status, "without {}", all[without].0);
    }
    server.stop().await;
}

#[tokio::test]
async fn the_worker_token_opens_worker_sockets_only() {
    let server = start(config()).await;
    let path = "/ws/worker/w1/term";
    let socket = server.websocket(path, WORKER_TOKEN).await;
    assert!(socket.is_ok());
    let almost = format!("{WORKER_TOKEN}x");
    assert_eq!(server.websocket(path, &almost).await.unwrap_err().0, 401);
    let refusal = server.websocket("/t/echo", WORKER_TOKEN).await.unwrap_err();
    assert_eq!(refusal.0, 401);
    server.stop().await;

    // An empty token in the configuration opens nothing.
    let mut config = config();
    config.auth.worker_bearer_token = Some(provide_uterm::serverconfig::Secret::default());
    let server = TestServer::run(
        {
            let registry = std::sync::Arc::new(provide_uterm::server::MemoryRegistry::new());
            let core = provide_uterm::server::ServerCore::new(
                &config,
                provide_uterm::hub::new_real_clock(),
                |_| {},
            );
            provide_uterm::server::ServerBuilder::new(config, core.unwrap(), registry)
                .test_mode(false)
                .routes(probes)
                .build()
        },
        std::sync::Arc::default(),
    )
    .await;
    let headers = [("authorization", "Bearer ")];
    let refusal = server.websocket_with(path, &headers).await.unwrap_err();
    assert_eq!(refusal.0, 401);
    server.stop().await;
}

#[tokio::test]
async fn test_mode_lets_anybody_in() {
    let server =
        TestServer::start_with(config(), |builder| builder.routes(probes).test_mode(true)).await;
    let mut socket = server.websocket("/t/echo", "").await.unwrap();
    assert_eq!(text(&mut socket).await, "test-admin");
    // Only WebSockets.
    assert_eq!(server.get("/api/security-posture", "").await.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn foreign_pages_are_turned_away() {
    let mut listed = config();
    listed.server.allowed_origins = vec!["https://OK.example/".to_owned()];
    let server = start(listed).await;
    let own = format!("http://{}", server.address);
    let bearer = format!("Bearer {}", server.tokens.admin);
    for (origins, admitted) in [
        (vec![], true),
        (vec![own.as_str()], true),
        (vec!["https://ok.example"], true),
        (vec!["https://evil.example"], false),
        (vec!["null"], false),
        (vec!["https://ok.example", "https://evil.example"], false),
    ] {
        let mut headers = vec![("authorization", bearer.as_str())];
        headers.extend(origins.iter().map(|origin| ("origin", *origin)));
        match server.websocket_with("/t/echo", &headers).await {
            Ok(_) => assert!(admitted, "{origins:?}"),
            Err((status, body)) => {
                assert!(!admitted, "{origins:?}");
                assert_eq!(status, 403);
                assert_eq!(body, r#"{"detail":"origin not allowed"}"#);
            }
        }
    }
    server.stop().await;

    let mut any = config();
    any.server.allowed_origins = vec!["*".to_owned()];
    let server = start(any).await;
    let bearer = format!("Bearer {}", server.tokens.admin);
    let headers = [
        ("authorization", bearer.as_str()),
        ("origin", "https://evil.example"),
    ];
    assert!(server.websocket_with("/t/echo", &headers).await.is_ok());
    server.stop().await;
}

#[tokio::test]
async fn messages_and_a_close() {
    let server = start(config()).await;
    let mut socket = server
        .websocket("/t/echo", &server.tokens.admin)
        .await
        .unwrap();
    text(&mut socket).await;
    socket.send(Message::Text("héllo".into())).await.unwrap();
    assert_eq!(text(&mut socket).await, "héllo");
    socket
        .send(Message::Binary(vec![0x61, 0xff].into()))
        .await
        .unwrap();
    assert_eq!(text(&mut socket).await, "a\u{ff}");

    socket.send(Message::Text("close".into())).await.unwrap();
    let (code, reason) = closed(&mut socket).await.unwrap();
    // 61 two-byte characters are all that fit.
    assert_eq!((code, reason), (4001, "ü".repeat(61)));
    server.stop().await;
}

#[tokio::test]
async fn a_message_over_the_limit_ends_the_connection() {
    let server = start(config()).await;
    let mut socket = server
        .websocket("/t/echo", &server.tokens.admin)
        .await
        .unwrap();
    text(&mut socket).await;
    let limit = server.server.state().hub.max_ws_message_bytes();
    let fits = "x".repeat(limit);
    socket
        .send(Message::Text(fits.clone().into()))
        .await
        .unwrap();
    assert_eq!(text(&mut socket).await.len(), limit);
    let _ = socket.send(Message::Text(format!("{fits}x").into())).await;
    // The server hangs up on the unread rest, which may overtake the reason.
    if let Some((code, _)) = closed(&mut socket).await {
        assert_eq!(code, 1009);
    }
    server.stop().await;
}

/// A computer that sleeps says no goodbye.
#[tokio::test]
async fn whoever_does_not_answer_is_let_go() {
    let server = start(config()).await;
    let mut socket = server
        .websocket("/t/echo", &server.tokens.admin)
        .await
        .unwrap();
    text(&mut socket).await;
    tokio::time::pause();
    let begun = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(41)).await;
    tokio::time::resume();
    let ping = socket.next().await.unwrap().unwrap();
    assert!(ping.is_ping(), "{ping:?}");
    let why = (1011, "keepalive ping timeout".to_owned());
    assert_eq!(closed(&mut socket).await, Some(why));
    assert!(begun.elapsed().as_secs() < 45);
    server.stop().await;
}

#[tokio::test]
async fn a_handler_that_panics_drops_its_connection() {
    let server = start(config()).await;
    let mut socket = server
        .websocket("/t/panic", &server.tokens.admin)
        .await
        .unwrap();
    assert_eq!(closed(&mut socket).await, None);
    assert_eq!(server.get("/healthz", "").await.status, 200);
    server.stop().await;
}

/// The hub closes a worker whose peer does not answer: the caller waits the
/// grace and no longer.
#[tokio::test]
async fn a_silent_peer_does_not_hold_up_a_close() {
    let server = start(config()).await;
    let _socket = server
        .websocket("/ws/worker/w1/term", WORKER_TOKEN)
        .await
        .unwrap();
    let hub = server.server.state().hub.clone();
    within(async {
        while !hub.has_worker_socket("w1") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let started = Instant::now();
    let _ = within(hub.disconnect_worker("w1")).await;
    assert!(started.elapsed() < Duration::from_secs(4));
    server.stop().await;
}

#[tokio::test]
async fn hub_messages_reach_a_worker() {
    let server = start(config()).await;
    let mut socket = server
        .websocket("/ws/worker/w1/term", WORKER_TOKEN)
        .await
        .unwrap();
    let hub = server.server.state().hub.clone();
    let message = object(json!({"type": "input", "data": "ls\r"}));
    within(async {
        while !hub.send_worker("w1", &message, None).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    // It is asked for its screen first.
    let first = text(&mut socket).await;
    assert!(first.contains(r#""type":"snapshot_req""#), "{first}");
    assert_eq!(text(&mut socket).await, "ls\r");
    let close = CloseFrame {
        code: CloseCode::Normal,
        reason: "".into(),
    };
    socket.close(Some(close)).await.unwrap();
    within(async {
        while hub.has_worker_socket("w1") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    server.stop().await;
}

#[tokio::test]
async fn browser_roles_come_from_the_session() {
    let server = start(config()).await;
    server.add_session("s", Some("alice"), "public");
    server.add_session("p", Some("alice"), "private");
    let alice = token("alice", "viewer", json!({}));
    let path = |id: &str| format!("/ws/browser/{id}/term");
    let admin = &server.tokens.admin;
    let viewer = &server.tokens.viewer;
    for (id, token, role) in [
        ("s", admin, "admin"),
        ("s", viewer, "viewer"),
        ("unregistered", admin, "admin"),
    ] {
        let mut socket = server.websocket(&path(id), token).await.unwrap();
        assert_eq!(role_of(&mut socket).await, role, "{id}");
    }
    assert!(server.websocket(&path("p"), &alice).await.is_ok());
    for id in ["p", "unregistered"] {
        let (status, body) = server.websocket(&path(id), viewer).await.unwrap_err();
        let refusal = r#"{"detail":"insufficient privileges"}"#;
        assert_eq!((status, body.as_str()), (403, refusal), "{id}");
    }
    server.stop().await;

    let mut adhoc = config();
    adhoc.auth.allow_adhoc_browser_observers = true;
    let server = start(adhoc).await;
    for (token, role) in [
        (&server.tokens.operator, "operator"),
        (&server.tokens.viewer, "viewer"),
    ] {
        let mut socket = server.websocket(&path("x"), token).await.unwrap();
        assert_eq!(role_of(&mut socket).await, role);
    }
    server.stop().await;
}

/// A worker without a registered session, by the reference's corpus.
#[tokio::test]
async fn an_ad_hoc_worker_is_the_global_admins() {
    let corpus = golden("security_identity");
    let cases = corpus["adhoc_worker"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    for observers in [false, true] {
        let mut config = config();
        config.auth.allow_adhoc_browser_observers = observers;
        let server = start(config).await;
        for case in cases.iter().filter(|case| case["observers"] == observers) {
            let scope = &case["admin_session_scope"];
            let claims = if scope.is_null() {
                json!({})
            } else {
                json!({"admin_session_scope": scope})
            };
            let caller = token("alice", case["role"].as_str().unwrap(), claims);
            let path = "/ws/browser/w1/term";
            let opened = server.websocket(path, &caller).await;
            if let Some(role) = case["browser_role"].as_str() {
                assert_eq!(role_of(&mut opened.unwrap()).await, role, "{case}");
            } else {
                assert_eq!(opened.unwrap_err().0, 403, "{case}");
            }
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn stopping_waits_for_sockets() {
    let server = start(config()).await;
    let mut socket = server
        .websocket("/t/stuck", &server.tokens.admin)
        .await
        .unwrap();
    let started = Instant::now();
    server.stop().await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(closed(&mut socket).await, None);
}
