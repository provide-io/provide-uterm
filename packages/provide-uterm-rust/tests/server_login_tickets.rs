// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Integration tests for loopback login tickets (`POST /auth/ticket`,
//! `GET /auth/ticket?ticket=...`, and `GET /app/?ticket=...`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod server_support;

use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use provide_uterm::hub::{ManualClock, SharedClock};
use provide_uterm::server::LoginTicketStore;
use server_support::{config, TestServer};
use tower::ServiceExt as _;

#[tokio::test]
async fn mint_and_exchange_via_app_path_sets_cookie_and_authenticates() {
    let server = TestServer::start(config()).await;

    let minted = server
        .send("POST", "/auth/ticket", &server.tokens.admin, None)
        .await;
    assert_eq!(minted.status, 200, "{}", minted.body);
    let body = minted.json();
    let ticket = body["ticket"].as_str().expect("ticket string");
    let url = body["url"].as_str().expect("url string");
    assert_eq!(url, format!("/app/?ticket={ticket}"));
    assert_eq!(body["expires_in"].as_u64(), Some(120));

    // Exchange via GET /app/?ticket=<t> without Authorization header.
    let exchanged = server.get(url, "").await;
    assert_eq!(exchanged.status, 303, "{}", exchanged.body);
    assert_eq!(exchanged.header("location"), Some("/app/"));
    let cookie = exchanged.header("set-cookie").expect("set-cookie header");
    assert!(
        cookie.starts_with(&format!("uterm_token={};", server.tokens.admin)),
        "{cookie}"
    );
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Strict"), "{cookie}");
    assert!(cookie.contains("Path=/"), "{cookie}");

    // The cookie authenticates a follow-up GET /app/.
    let cookie_pair = cookie.split(';').next().unwrap();
    let authed = server
        .raw("GET", "/app/", &[("Cookie", cookie_pair)], "")
        .await;
    assert_eq!(authed.status, 200, "{}", authed.body);

    // Single-use: replaying the ticket fails with 401.
    let replay = server.get(url, "").await;
    assert_eq!(replay.status, 401, "{}", replay.body);

    server.stop().await;
}

#[tokio::test]
async fn exchange_via_auth_ticket_endpoint_and_rejects_invalid_or_reused() {
    let server = TestServer::start(config()).await;

    let minted = server
        .send("POST", "/auth/ticket", &server.tokens.operator, None)
        .await;
    assert_eq!(minted.status, 200);
    let ticket = minted.json()["ticket"].as_str().unwrap().to_owned();

    let exchanged = server
        .get(&format!("/auth/ticket?ticket={ticket}"), "")
        .await;
    assert_eq!(exchanged.status, 303);
    assert_eq!(exchanged.header("location"), Some("/app/"));
    let cookie = exchanged.header("set-cookie").expect("set-cookie");
    assert!(cookie.contains(&format!("uterm_token={}", server.tokens.operator)));

    // Reused ticket -> 401.
    let reused = server
        .get(&format!("/auth/ticket?ticket={ticket}"), "")
        .await;
    assert_eq!(reused.status, 401);

    // Missing or bogus ticket -> 401.
    assert_eq!(server.get("/auth/ticket", "").await.status, 401);
    assert_eq!(
        server.get("/auth/ticket?ticket=bogus", "").await.status,
        401
    );
    assert_eq!(server.get("/app/?ticket=bogus", "").await.status, 401);

    // Plain /app/ without ticket or auth still requires authentication.
    assert_eq!(server.get("/app/", "").await.status, 401);

    server.stop().await;
}

#[tokio::test]
async fn expired_ticket_is_rejected_with_401() {
    let clock = Arc::new(ManualClock::new(1000.0));
    let store =
        Arc::new(LoginTicketStore::new(60.0, 256, Arc::clone(&clock) as SharedClock).unwrap());
    let server = TestServer::start_with(config(), |builder| builder.login_tickets(store)).await;

    let minted = server
        .send("POST", "/auth/ticket", &server.tokens.admin, None)
        .await;
    assert_eq!(minted.status, 200);
    assert_eq!(minted.json()["expires_in"].as_u64(), Some(60));
    let url = minted.json()["url"].as_str().unwrap().to_owned();

    clock.set_monotonic(60.0);
    let expired = server.get(&url, "").await;
    assert_eq!(expired.status, 401, "{}", expired.body);

    server.stop().await;
}

#[tokio::test]
async fn rejects_forwarded_headers_and_unauthenticated_mint() {
    let server = TestServer::start(config()).await;

    // Unauthenticated POST /auth/ticket -> 401.
    assert_eq!(
        server.send("POST", "/auth/ticket", "", None).await.status,
        401
    );
    assert_eq!(
        server
            .send("POST", "/auth/ticket", "not-a-valid-jwt", None)
            .await
            .status,
        401
    );

    // Forwarded headers on POST /auth/ticket -> 403.
    let bearer = format!("Bearer {}", server.tokens.admin);
    let xff_mint = server
        .raw(
            "POST",
            "/auth/ticket",
            &[
                ("Authorization", &bearer),
                ("X-Forwarded-For", "203.0.113.5"),
            ],
            "",
        )
        .await;
    assert_eq!(xff_mint.status, 403);

    let fwd_mint = server
        .raw(
            "POST",
            "/auth/ticket",
            &[("Authorization", &bearer), ("Forwarded", "for=203.0.113.5")],
            "",
        )
        .await;
    assert_eq!(fwd_mint.status, 403);

    // Mint a valid ticket, then attempt exchange with forwarding headers -> 403 without consuming.
    let minted = server
        .send("POST", "/auth/ticket", &server.tokens.admin, None)
        .await;
    assert_eq!(minted.status, 200);
    let url = minted.json()["url"].as_str().unwrap().to_owned();

    let xff_ex = server
        .raw("GET", &url, &[("X-Forwarded-For", "127.0.0.1")], "")
        .await;
    assert_eq!(xff_ex.status, 403);

    let fwd_ex = server
        .raw("GET", &url, &[("Forwarded", "for=127.0.0.1")], "")
        .await;
    assert_eq!(fwd_ex.status, 403);

    // Direct loopback exchange still succeeds because forwarded attempts did not consume it.
    let direct = server.get(&url, "").await;
    assert_eq!(direct.status, 303);

    server.stop().await;
}

#[tokio::test]
async fn non_loopback_peer_rejected_with_403() {
    let server = TestServer::start(config()).await;
    let ticket = server
        .server
        .state()
        .login_tickets
        .issue(&server.tokens.admin)
        .unwrap();

    // Calling the router directly without a loopback Peer extension fails closed with 403.
    let app = server.server.handler();
    let req = Request::builder()
        .method("GET")
        .uri(format!("/auth/ticket?ticket={ticket}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 403);

    let req = Request::builder()
        .method("GET")
        .uri(format!("/app/?ticket={ticket}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 403);

    let req = Request::builder()
        .method("POST")
        .uri("/auth/ticket")
        .header("authorization", format!("Bearer {}", server.tokens.admin))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 403);

    server.stop().await;
}
