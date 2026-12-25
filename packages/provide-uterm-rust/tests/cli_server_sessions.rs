// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What `uterm server` says of its sessions: their recordings and tunnels.

// Reason: a test asserts by panicking.
#![allow(clippy::expect_used)]

mod hosted_kit;

use hosted_kit::{until, Home, NO_SESSIONS};
use provide_uterm::cli::wait_ready;
use serde_json::{json, Value};

const RECORDED: &str = "[[sessions]]\nsession_id = \"main\"\nconnector_type = \"shell\"\n\
                        input_mode = \"hijack\"\nrecording_enabled = true\n";

#[tokio::test]
async fn a_recording_read_at_once_has_the_output() {
    let home = Home::new();
    let server = home.serve(RECORDED).await;
    hosted_kit::within(wait_ready(&server.sessions)).await;
    let taken = json!({"owner": "robot", "lease_s": 60});
    let (status, taken) = server
        .call("POST", "/worker/main/hijack/acquire", Some(taken))
        .await;
    assert_eq!(status, 200, "{taken}");
    let lease = taken["hijack_id"].as_str().expect("a lease");
    let keys = json!({"keys": "echo marmalade\r"});
    let send = format!("/worker/main/hijack/{lease}/send");
    let (status, sent) = server.call("POST", &send, Some(keys)).await;
    assert_eq!(status, 200, "{sent}");
    until("the output is there", || async {
        let (_, screen) = server
            .call("GET", "/api/sessions/main/snapshot", None)
            .await;
        screen.to_string().contains("marmalade")
    })
    .await;

    let (status, entries) = server
        .call("GET", "/api/sessions/main/recording/entries", None)
        .await;
    assert_eq!(status, 200, "{entries}");
    let output = entries.as_array().expect("entries").iter();
    let output = output.filter(|entry| entry["event"] != "send");
    let shown = output.filter(|entry| entry.to_string().contains("marmalade"));
    assert!(shown.count() > 0, "{entries}");
    let nobody = server
        .call("GET", "/api/sessions/none/recording/entries", None)
        .await;
    assert_eq!(nobody.0, 404);
    server.stop().await;
}

#[tokio::test]
async fn a_tunnel_is_connected_while_its_agent_is() {
    let home = Home::new();
    let server = home.serve(NO_SESSIONS).await;
    let made = json!({"tunnel_type": "terminal", "display_name": "t"});
    let (status, made) = server.call("POST", "/api/tunnels", Some(made)).await;
    assert_eq!(status, 200, "{made}");
    let id = made["tunnel_id"].as_str().expect("an id");
    let session = format!("/api/sessions/{id}");
    let state = |status: &Value| {
        let lifecycle = status["lifecycle_state"].as_str().map(str::to_owned);
        (status["connected"].as_bool(), lifecycle)
    };
    let shows = |connected: bool, lifecycle: &'static str| {
        let (server, session) = (&server, &session);
        until(lifecycle, move || async move {
            let (_, status) = server.call("GET", session, None).await;
            state(&status) == (Some(connected), Some(lifecycle.to_owned()))
        })
    };
    shows(false, "stopped").await;

    let worker = made["worker_token"].as_str().expect("a token");
    let mut agent = server.websocket(&format!("/tunnel/{id}"), worker).await;
    shows(true, "running").await;
    let (_, status) = server.call("GET", &session, None).await;
    assert_eq!(status["stopped_at"], Value::Null, "{status}");

    agent.close(None).await.expect("closed");
    shows(false, "stopped").await;
    let (_, status) = server.call("GET", &session, None).await;
    assert!(status["stopped_at"].is_number(), "{status}");
    server.stop().await;
}
