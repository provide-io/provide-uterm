// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a caller without credentials gets from every route there is.
//!
//! The lists are written out on purpose. A route that is new, that gained a
//! method, or that lost its check fails here until somebody has looked at it
//! and entered it.

#![cfg(test)]

mod server_support;

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use provide_uterm::hub::new_real_clock;
use provide_uterm::manager::ManagerConfig;
use provide_uterm::serverauth::ApiKeyStore;
use provide_uterm::serverconfig::UtermServerConfig;
use serde_json::json;
use server_support::{config, golden, within, TestServer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tower::ServiceExt as _;

/// Open to anyone.
const PUBLIC: &[&str] = &[
    "GET /_terminal/{*path}",
    "GET /api/health",
    "GET /healthz",
    "GET /readyz",
    "GET /s/{session_id}",
    "HEAD /_terminal/{*path}",
];

/// For somebody the server knows. Some have no such method, and say so to them
/// alone.
const GUARDED: &[&str] = &[
    "DELETE /api/fanout/groups/{group_id}",
    "DELETE /api/graphical-targets/{target_id}",
    "DELETE /api/keys/{key_id}",
    "DELETE /api/profiles",
    "DELETE /api/profiles/{profile_id}",
    "DELETE /api/sessions",
    "DELETE /api/sessions/{session_id}",
    "DELETE /api/sessions/{session_id}/webhooks",
    "DELETE /api/sessions/{session_id}/webhooks/{webhook_id}",
    "DELETE /api/tunnels/{tunnel_id}/tokens",
    "GET /api/approvals",
    "GET /api/durability/capabilities",
    "GET /api/fanout/groups",
    "GET /api/graphical-targets",
    "GET /api/graphical-targets/{target_id}",
    "GET /api/keys",
    "GET /api/metrics",
    "GET /api/metrics/prometheus",
    "GET /api/previous-sessions",
    "GET /api/previous-sessions/{session_id}",
    "GET /api/profiles",
    "GET /api/profiles/{profile_id}",
    "GET /api/security-posture",
    "GET /api/sessions",
    "GET /api/sessions/{session_id}",
    "GET /api/sessions/{session_id}/events",
    "GET /api/sessions/{session_id}/events/stream",
    "GET /api/sessions/{session_id}/events/watch",
    "GET /api/sessions/{session_id}/recording",
    "GET /api/sessions/{session_id}/recording/download",
    "GET /api/sessions/{session_id}/recording/entries",
    "GET /api/sessions/{session_id}/snapshot",
    "GET /api/sessions/{session_id}/webhooks",
    "GET /app/",
    "GET /app/connect",
    "GET /app/inspect/{session_id}",
    "GET /app/operator/{session_id}",
    "GET /app/replay/{session_id}",
    "GET /app/session/{session_id}",
    "GET /auth/ticket",
    "GET /worker/{worker_id}/hijack/{hijack_id}/events",
    "GET /worker/{worker_id}/hijack/{hijack_id}/gui/screenshot",
    "GET /worker/{worker_id}/hijack/{hijack_id}/snapshot",
    "HEAD /api/profiles",
    "HEAD /api/profiles/{profile_id}",
    "HEAD /api/sessions",
    "HEAD /api/sessions/{session_id}",
    "HEAD /api/sessions/{session_id}/webhooks",
    "OPTIONS /api/profiles",
    "OPTIONS /api/profiles/{profile_id}",
    "OPTIONS /api/sessions",
    "OPTIONS /api/sessions/{session_id}",
    "OPTIONS /api/sessions/{session_id}/webhooks",
    "PATCH /api/previous-sessions/{session_id}",
    "PATCH /api/profiles",
    "PATCH /api/profiles/{profile_id}",
    "PATCH /api/sessions",
    "PATCH /api/sessions/{session_id}",
    "PATCH /api/sessions/{session_id}/webhooks",
    "POST /api/approvals/{request_id}/approve",
    "POST /api/approvals/{request_id}/reject",
    "POST /api/connect",
    "POST /api/fanout/groups",
    "POST /api/fanout/groups/{group_id}/grants",
    "POST /api/fanout/groups/{group_id}/send",
    "POST /api/graphical-targets",
    "POST /api/keys",
    "POST /api/pam-events",
    "POST /api/profiles",
    "POST /api/profiles/{profile_id}",
    "POST /api/profiles/{profile_id}/connect",
    "POST /api/sessions",
    "POST /api/sessions/{session_id}",
    "POST /api/sessions/{session_id}/analyze",
    "POST /api/sessions/{session_id}/annotate",
    "POST /api/sessions/{session_id}/clear",
    "POST /api/sessions/{session_id}/connect",
    "POST /api/sessions/{session_id}/disconnect",
    "POST /api/sessions/{session_id}/mode",
    "POST /api/sessions/{session_id}/restart",
    "POST /api/sessions/{session_id}/viewers/revoke",
    "POST /api/sessions/{session_id}/webhooks",
    "POST /api/tunnels",
    "POST /api/tunnels/{tunnel_id}/tokens/rotate",
    "POST /auth/ticket",
    "POST /worker/{worker_id}/disconnect_worker",
    "POST /worker/{worker_id}/gui/attach",
    "POST /worker/{worker_id}/hijack/acquire",
    "POST /worker/{worker_id}/hijack/{hijack_id}/gui/click",
    "POST /worker/{worker_id}/hijack/{hijack_id}/gui/drag",
    "POST /worker/{worker_id}/hijack/{hijack_id}/gui/key",
    "POST /worker/{worker_id}/hijack/{hijack_id}/gui/type",
    "POST /worker/{worker_id}/hijack/{hijack_id}/heartbeat",
    "POST /worker/{worker_id}/hijack/{hijack_id}/release",
    "POST /worker/{worker_id}/hijack/{hijack_id}/send",
    "POST /worker/{worker_id}/hijack/{hijack_id}/step",
    "POST /worker/{worker_id}/input_mode",
    "PUT /api/graphical-targets/{target_id}",
    "PUT /api/profiles",
    "PUT /api/profiles/{profile_id}",
    "PUT /api/sessions",
    "PUT /api/sessions/{session_id}",
    "PUT /api/sessions/{session_id}/webhooks",
    "WS /tunnel/{worker_id}",
    "WS /worker/{worker_id}/hijack/{hijack_id}/gui/vnc",
    "WS /ws/browser/{worker_id}/term",
    "WS /ws/worker/{worker_id}/term",
];

/// What the manager serves to anyone: pages of a dashboard and their files.
const MANAGER_PATHS: &[&str] = &[
    "/",
    "/dashboard",
    "/hijack",
    "/hijack/",
    "/hijack/hijack.html",
];
const MANAGER_PREFIXES: &[&str] = &["/static/", "/hijack/assets/"];

const METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// A path the route matches. Every parameter names the session `s`.
fn concrete(route: &str) -> String {
    let segments = route.split('/').map(|segment| match segment {
        "{*path}" => "app.js",
        parameter if parameter.starts_with('{') => "s",
        other => other,
    });
    segments.collect::<Vec<_>>().join("/")
}

/// The routes that answer a caller without credentials, and those that refuse.
async fn walk(config: UtermServerConfig) -> (Vec<String>, Vec<String>) {
    let frontend = tempfile::tempdir().unwrap();
    std::fs::write(frontend.path().join("app.js"), "1").unwrap();
    let root = frontend.path().to_path_buf();
    let server = TestServer::start_with(config, |builder| builder.frontend_dir(root)).await;
    // Everybody who is somebody may read it, and nobody else.
    server.add_session("s", Some("alice"), "public");

    // Exercise the same middleware without opening a TCP connection for every
    // method on every path. Only the WebSocket upgrades need a live connection.
    let handler = server.server.handler();
    let http_status = async |method: &str, path: &str| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", server.address.to_string())
            .header("content-length", "0")
            .body(Body::empty())
            .unwrap();
        let reply = within(handler.clone().oneshot(request)).await.unwrap();
        reply.status().as_u16()
    };
    let (mut public, mut guarded) = (Vec::new(), Vec::new());
    for route in server.server.paths() {
        let path = concrete(route);
        let is_socket = http_status("GET", &path).await == 404;
        if is_socket {
            let name = format!("WS {route}");
            match server.websocket(&path, "").await {
                Err((401, _)) => guarded.push(name),
                _ => public.push(name),
            }
        }
        for method in METHODS {
            let status = http_status(method, &path).await;
            let name = format!("{method} {route}");
            // In-process requests have no TCP peer. Ticket routes require
            // loopback before checking credentials. The live corpus below
            // checks the separate 401 response over a local connection.
            if route == "/auth/ticket" && matches!(method, "GET" | "POST") {
                assert_eq!(status, 403, "{name} without a peer");
                guarded.push(name);
                continue;
            }
            match status {
                401 => guarded.push(name),
                // It has no such method, or is for WebSockets only.
                405 => {}
                404 if is_socket => {}
                _ => public.push(name),
            }
        }
    }
    server.stop().await;
    public.sort();
    guarded.sort();
    (public, guarded)
}

#[tokio::test]
async fn every_route_asks_who_is_calling_unless_it_is_listed() {
    for mode in ["jwt", "header", "api_key", "webhook"] {
        let mut config = config();
        config.auth.mode = mode.to_owned();
        config.auth.header_mode_acknowledged = true;
        let (public, guarded) = walk(config).await;
        assert_eq!(public, PUBLIC, "open to anyone in mode {mode}");
        assert_eq!(guarded, GUARDED, "for somebody known in mode {mode}");
    }
}

/// Whether it is a page about its own API, which the reference's framework adds.
fn is_about_itself(route: &str) -> bool {
    let pages = ["/docs", "/openapi.json", "/redoc"];
    pages.iter().any(|page| route.starts_with(page))
}

/// Every route of the reference, called with nothing to say who calls.
#[tokio::test]
async fn a_stranger_is_answered_as_by_the_reference() {
    let rows = golden("routeaccess")["server"].clone();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 120);
    let frontend = tempfile::tempdir().unwrap();
    let root = frontend.path().to_path_buf();
    let server = TestServer::start_with(config(), |builder| builder.frontend_dir(root)).await;
    let (mut differ, mut asked) = (Vec::new(), 0);
    for row in rows {
        let (method, route) = (&row["method"], row["path"].as_str().unwrap());
        if is_about_itself(route) {
            continue;
        }
        let path = concrete(route);
        let status = if method == "WS" {
            server.websocket(&path, "").await.unwrap_err().0
        } else {
            let method = method.as_str().unwrap();
            server
                .send(method, &path, "", Some(&json!({})))
                .await
                .status
        };
        if row["status"] != status {
            differ.push(format!("{status} for {row}"));
        }
        asked += 1;
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    assert_eq!(asked, 112);
    server.stop().await;
}

/// A route without the names of its parameters, which are each server's own.
fn shape(route: &str) -> String {
    let segments = route.split('/').map(|segment| match segment {
        "{*path}" | "{path}" => "*",
        parameter if parameter.starts_with('{') => "{}",
        other => other,
    });
    segments.collect::<Vec<_>>().join("/")
}

/// The reference's list of what it serves: no path of it is missing here, none
/// is served that it does not have, and each path has its methods. A stranger
/// is refused at a path that nobody serves, too, so that the test above does
/// not notice.
#[tokio::test]
async fn every_route_of_the_reference_is_served_and_no_other() {
    let rows = golden("routeaccess")["server"].clone();
    let rows: Vec<(&str, &str)> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["method"].as_str().unwrap(),
                row["path"].as_str().unwrap(),
            )
        })
        .filter(|(_, path)| !is_about_itself(path))
        .collect();
    let frontend = tempfile::tempdir().unwrap();
    let root = frontend.path().to_path_buf();
    let server = TestServer::start_with(config(), |builder| builder.frontend_dir(root)).await;
    let theirs: BTreeSet<_> = rows.iter().map(|(_, path)| shape(path)).collect();
    let ours: BTreeSet<_> = server
        .server
        .paths()
        .iter()
        .map(|path| shape(path))
        .collect();
    let missing: Vec<_> = theirs.difference(&ours).collect();
    let more: Vec<_> = ours.difference(&theirs).collect();
    assert_eq!((missing, more), (vec![], vec![]));
    let admin = &server.tokens.admin;
    let mut without = Vec::new();
    for (method, path) in rows {
        if method != "WS" {
            let (at, body) = (concrete(path), json!({}));
            let answer = server.send(method, &at, admin, Some(&body)).await;
            if answer.status == 405 {
                without.push(format!("{method} {path}"));
            }
        }
    }
    // Five paths have every method in the list, some only to say that there is
    // none; which, is recorded by itself.
    let allowed = golden("apiroutes")["allowed"].clone();
    let mut says_no = Vec::new();
    for path in [
        "/api/profiles",
        "/api/profiles/{profile_id}",
        "/api/sessions",
        "/api/sessions/{session_id}",
        "/api/sessions/{session_id}/webhooks",
    ] {
        let named = path.replace("{profile_id}", "p1");
        let named = named.replace("{session_id}", "w1");
        let mut recorded = allowed.as_array().unwrap().iter();
        let recorded = recorded.find(|row| row["path"] == *named).unwrap();
        let has = recorded["methods"].as_array().unwrap();
        let none = METHODS
            .iter()
            .filter(|method| !has.contains(&json!(method)));
        says_no.extend(none.map(|method| format!("{method} {path}")));
    }
    without.sort();
    says_no.sort();
    assert_eq!(without, says_no);
    server.stop().await;
}

/// A mode for API keys only refuses everything else as every mode does.
#[tokio::test]
async fn a_mode_for_keys_only_takes_nothing_else() {
    let rows = golden("security_identity")["auth_modes"].clone();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 10);
    for row in rows {
        let mut config = config();
        config.auth.mode = row["mode"].as_str().unwrap().to_owned();
        config.auth.api_keys_enabled = true;
        let keys = Arc::new(ApiKeyStore::new(new_real_clock()));
        let scopes = BTreeSet::from(["admin".to_owned()]);
        let (key, _) = keys
            .create_for_tenant("t1", "corpus", scopes, None)
            .unwrap();
        let server = TestServer::start_with(config, |builder| builder.api_keys(keys)).await;
        let headers: Vec<_> = row["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str(),
                    value.as_str().unwrap().replace("{key}", key.expose()),
                )
            })
            .collect();
        let headers: Vec<_> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let reply = server.raw("GET", "/api/sessions", &headers, "").await;
        assert_eq!(json!(reply.status), row["status"], "{row}");
        server.stop().await;
    }
}

/// The manager checks in front of its router, so even a path it does not have
/// asks for the token (`manager/tests/app.rs`). What it does not ask at is a
/// list already.
#[test]
fn the_manager_is_open_at_the_listed_paths_only() {
    let defaults = ManagerConfig::default();
    assert_eq!(defaults.auth_public_paths, MANAGER_PATHS);
    assert_eq!(defaults.auth_public_prefixes, MANAGER_PREFIXES);
}

/// A token that is not ASCII is as wrong as any other.
#[tokio::test]
async fn a_worker_with_a_wrong_token_is_refused() {
    let rows = golden("security_identity")["worker_token_refusals"].clone();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 6);
    let server = TestServer::start(config()).await;
    for row in rows {
        let (path, presented) = (&row["path"], row["presented"].as_str().unwrap());
        let mut request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\
             Authorization: Bearer ",
            path.as_str().unwrap(),
            server.address
        )
        .into_bytes();
        // As Latin-1, one byte for each.
        request.extend(presented.chars().map(|c| u8::try_from(c).unwrap()));
        request.extend(b"\r\n\r\n");
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        stream.write_all(&request).await.unwrap();
        let mut status = [0; 12];
        stream.read_exact(&mut status).await.unwrap();
        let want = format!("HTTP/1.1 {}", row["status"]);
        assert_eq!(String::from_utf8_lossy(&status), want, "{row}");
    }
    server.stop().await;
}
