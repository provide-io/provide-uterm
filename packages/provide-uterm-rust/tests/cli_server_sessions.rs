// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What `uterm server` says of its sessions: their recordings and tunnels.

// Reason: a test asserts by panicking.
#![allow(clippy::expect_used)]

mod hosted_kit;

use hosted_kit::{until, Home, NO_SESSIONS};
use percent_encoding::{utf8_percent_encode, CONTROLS};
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

/// Whichever way a recording is read, by the reference's corpus. Each has a
/// server of its own, so that no other reader wrote it out before.
#[tokio::test]
async fn a_recording_is_written_out_before_it_is_read() {
    let corpus = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_output_golden.json"
    );
    let corpus = std::fs::read_to_string(corpus).expect("the corpus");
    let corpus: Value = serde_json::from_str(&corpus).expect("JSON");
    let cases = corpus["recording_reads"].as_array().expect("cases");
    assert_eq!(cases.len(), 2);
    for case in cases {
        let home = Home::new();
        let server = home.serve(RECORDED).await;
        hosted_kit::within(wait_ready(&server.sessions)).await;
        let note = Some(json!({"label": "note"}));
        let noted = server.call("POST", "/api/sessions/main/annotate", note);
        assert_eq!(noted.await.0, 200);
        let read = case["read"].as_str().expect("a way");
        let path = format!("/api/sessions/main/recording/{read}");
        let bearer = format!("Bearer {}", server.token);
        let headers = [("authorization", bearer.as_str())];
        let (status, _, body) = hosted_kit::ask(&server.url, "GET", &path, &headers, None).await;
        assert_eq!(status, 200, "{read}: {body}");
        let entries: Vec<Value> = if read == "download" {
            let lines = body.lines().map(serde_json::from_str);
            lines.collect::<Result<_, _>>().expect("JSON lines")
        } else {
            serde_json::from_str(&body).expect("entries")
        };
        // The connector's own output lies between them.
        let shown: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match entry["event"].as_str() {
                Some("annotation") => Some("note"),
                Some("log_start") => Some("log_start"),
                _ => None,
            })
            .collect();
        assert_eq!(case["events"], json!(shown), "{read}");
        server.stop().await;
    }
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

/// A name in any script, as long as one may be, goes all the way: over the
/// worker's socket, and through the routes of the terminal and of the session.
#[tokio::test]
async fn a_session_has_a_name_in_any_script() {
    for id in ["sp\u{e4}her-\u{65e5}\u{672c}_1".to_owned(), "x".repeat(200)] {
        let home = Home::new();
        let config = format!(
            "[[sessions]]\nsession_id = \"{id}\"\nconnector_type = \"shell\"\n\
             input_mode = \"hijack\"\n"
        );
        let server = home.serve(&config).await;
        hosted_kit::within(wait_ready(&server.sessions)).await;
        let path = utf8_percent_encode(&id, CONTROLS);
        let session = format!("/api/sessions/{path}");
        until("it is connected", || async {
            let (status, answer) = server.call("GET", &session, None).await;
            assert_eq!(status, 200, "{answer}");
            answer["session_id"] == id && answer["connected"] == true
        })
        .await;
        let taken = json!({"owner": "robot", "lease_s": 60});
        let acquire = format!("/worker/{path}/hijack/acquire");
        let (status, taken) = server.call("POST", &acquire, Some(taken)).await;
        assert_eq!(status, 200, "{taken}");
        let lease = taken["hijack_id"].as_str().expect("a lease");
        let send = format!("/worker/{path}/hijack/{lease}/send");
        let keys = json!({"keys": "echo marmalade\r"});
        let (status, sent) = server.call("POST", &send, Some(keys)).await;
        assert_eq!(status, 200, "{sent}");
        until("the output is there", || async {
            let (_, screen) = server
                .call("GET", &format!("{session}/snapshot"), None)
                .await;
            screen.to_string().contains("marmalade")
        })
        .await;
        server.stop().await;
    }
}
