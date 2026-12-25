// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the server tells the management tier. Ports
//! `server_discovery_test.go`.

#![cfg(test)]

mod server_support;

use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::Router;
use provide_uterm::serverconfig::{Secret, UtermServerConfig};
use serde_json::Value;
use server_support::{config, within, TestServer};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

type Heard = mpsc::UnboundedReceiver<(Uri, HeaderMap, Value)>;

/// A registry that answers with `status`.
async fn registry(status: StatusCode) -> (String, Heard) {
    let (sender, heard) = mpsc::unbounded_channel();
    let answer = move |uri: Uri, headers: HeaderMap, body: Bytes| async move {
        let body = serde_json::from_slice(&body).unwrap();
        let _ = sender.send((uri, headers, body));
        status
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/nodes", listener.local_addr().unwrap());
    let router = Router::new().fallback(answer);
    tokio::spawn(async move { axum::serve(listener, router).await });
    (url, heard)
}

fn announcing(url: String) -> UtermServerConfig {
    let mut config = config();
    config.server.node_id = "node-7".to_owned();
    config.governance.registry_webhook_url = Some(url);
    config.governance.registry_webhook_interval_s = 0.02;
    config
}

#[tokio::test]
async fn the_server_says_that_it_is_alive() {
    let (url, mut heard) = registry(StatusCode::OK).await;
    let mut config = announcing(url);
    config.governance.registry_webhook_secret = Some(Secret::new("sesame".to_owned()));
    let server = TestServer::start(config).await;
    server.add_session("secret-session", Some("ada"), "private");
    for _ in 0..3 {
        let (uri, headers, body) = within(heard.recv()).await.unwrap();
        assert_eq!(uri.path(), "/nodes");
        assert_eq!(headers["authorization"], "Bearer sesame");
        assert_eq!(headers["content-type"], "application/json");
        // How many there are, and never which.
        let names: Vec<&String> = body.as_object().unwrap().keys().collect();
        let expected = ["node_id", "active_sessions", "worker_count", "timestamp"];
        assert_eq!(names, expected);
        assert_eq!(body["node_id"], "node-7");
        assert_eq!(body["worker_count"], 0);
        assert!(body["timestamp"].is_number());
    }
    within(server.stop()).await;
    while heard.try_recv().is_ok() {}
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(heard.try_recv().is_err());
}

#[tokio::test]
async fn a_registry_that_fails_is_told_again() {
    let (url, mut heard) = registry(StatusCode::INTERNAL_SERVER_ERROR).await;
    let _server = TestServer::start(announcing(url)).await;
    for _ in 0..2 {
        let (_, headers, _) = within(heard.recv()).await.unwrap();
        assert!(!headers.contains_key("authorization"));
    }
}

#[tokio::test]
async fn nobody_is_told_without_a_provider_or_past_the_egress_rules() {
    let (url, mut heard) = registry(StatusCode::OK).await;
    let mut other = announcing(url);
    other.governance.discovery_provider = "none".to_owned();
    let other = TestServer::start(other).await;
    let blocked = announcing("https://169.254.169.254/nodes".to_owned());
    let blocked = TestServer::start(blocked).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(heard.try_recv().is_err());
    within(other.stop()).await;
    within(blocked.stop()).await;
}
