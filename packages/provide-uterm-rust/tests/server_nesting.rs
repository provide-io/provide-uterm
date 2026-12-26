// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The nesting of JSON from outside is checked before it is parsed: what nests
//! too deep gets the answer of what is no JSON, at every door.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_support;
mod server_ws_kit;

use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};
use provide_uterm::tunnelclient::{encode_frame, CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP};
use serde_json::json;
use server_support::{config, TestServer, WORKER_TOKEN};
use server_ws_kit::Peer;

use futures_util::SinkExt as _;
use tokio_tungstenite::tungstenite::Message;

const LEVELS: [usize; 3] = [65, 5_000, 200_000];

/// An object of `levels` containers one inside another, lists among them.
fn nested(levels: usize) -> String {
    let inner = levels - 1;
    format!("{{\"type\":{}1{}}}", "[".repeat(inner), "]".repeat(inner))
}

#[tokio::test]
async fn a_body_that_nests_too_deep_is_no_json() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let _worker = server.websocket("/ws/worker/s1/term", WORKER_TOKEN).await;
    let admin = &server.tokens.admin;
    let acquire = "/worker/s1/hijack/acquire";
    let taken = server.send("POST", acquire, admin, Some(&json!({}))).await;
    let lease = taken.json()["hijack_id"].as_str().unwrap().to_owned();
    let bearer = format!("Bearer {admin}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    let mut same = 0;
    for door in [
        "POST /api/approvals/r1/reject",
        "POST /api/connect",
        "POST /api/fanout/groups",
        "POST /api/graphical-targets",
        "PUT /api/graphical-targets/t1",
        "POST /api/keys",
        "POST /api/pam-events",
        "POST /api/profiles",
        "PUT /api/profiles/p1",
        "POST /api/profiles/p1/connect",
        "POST /api/sessions",
        "PATCH /api/sessions/s1",
        "POST /api/sessions/s1/analyze",
        "POST /api/sessions/s1/annotate",
        "POST /api/sessions/s1/mode",
        "POST /api/sessions/s1/viewers/revoke",
        "POST /api/sessions/s1/webhooks",
        "POST /api/tunnels",
        "POST /worker/s1/gui/attach",
        "POST /worker/s1/hijack/acquire",
        "POST /worker/s1/hijack/{lease}/gui/click",
        "POST /worker/s1/hijack/{lease}/gui/type",
        "POST /worker/s1/hijack/{lease}/heartbeat",
        "POST /worker/s1/hijack/{lease}/send",
        "POST /worker/s1/hijack/{lease}/step",
        "POST /worker/s1/input_mode",
    ] {
        let (method, path) = door.split_once(' ').unwrap();
        let path = path.replace("{lease}", &lease);
        let want = server.raw(method, &path, &headers, "{\"type\":").await;
        assert!(want.status < 500, "{door}: {}", want.status);
        for levels in LEVELS {
            let got = server.raw(method, &path, &headers, &nested(levels)).await;
            assert_eq!(got.status, want.status, "{door}: {levels}");
            same += 1;
        }
    }
    assert_eq!(same, 26 * LEVELS.len());
    server.stop().await;
}

#[tokio::test]
async fn a_token_that_nests_too_deep_names_nobody() {
    let server = TestServer::start(config()).await;
    let encode = |text: &str| BASE64_URL_SAFE_NO_PAD.encode(text);
    let signature = encode("signature");
    let header = encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    for levels in LEVELS {
        let deep = encode(&nested(levels));
        for token in [
            format!("{deep}.{}.{signature}", encode("{}")),
            format!("{header}.{deep}.{signature}"),
        ] {
            // Headers of a certain size are refused as such.
            let status = server.get("/api/sessions", &token).await.status;
            assert!([401, 431].contains(&status), "{levels}: {status}");
        }
    }
    let still_there = server.get("/api/sessions", &server.tokens.admin).await;
    assert_eq!(still_there.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn a_frame_that_nests_too_deep_ends_its_connection_alone() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let framed = |payload: &str| format!("\x10\x02{:08x}:{payload}", payload.len());
    for levels in [33, 5_000, 200_000] {
        for (path, token) in [
            ("/ws/worker/s1/term", WORKER_TOKEN),
            ("/ws/browser/s1/term", server.tokens.admin.as_str()),
        ] {
            let mut ends = Vec::new();
            for payload in ["[1]".to_owned(), nested(levels)] {
                let mut peer = Peer::new(server.websocket(path, token).await.unwrap());
                peer.raw(&framed(&payload)).await;
                ends.push(peer.end().await.map(|(code, _)| code));
            }
            assert_eq!(ends[0], ends[1], "{path}: {levels}");
        }
        // An agent stays connected: its message is skipped.
        let mut agent = server.websocket("/tunnel/t1", WORKER_TOKEN).await.unwrap();
        for channel in [CHANNEL_CONTROL, CHANNEL_HTTP] {
            let frame = encode_frame(channel, nested(levels.max(65)).as_bytes(), 0);
            agent.send(Message::Binary(frame.into())).await.unwrap();
        }
        let hub = &server.server.state().hub;
        while !hub.has_worker_socket("t1") {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let path = "/ws/browser/t1/term";
        let viewer = server.websocket(path, &server.tokens.admin).await;
        let mut viewer = Peer::new(viewer.unwrap());
        viewer.until("hello").await;
        let frame = encode_frame(CHANNEL_DATA, b"still here", 0);
        agent.send(Message::Binary(frame.into())).await.unwrap();
        assert_eq!(viewer.until("term").await["data"], "still here");
    }
    server.stop().await;
}
