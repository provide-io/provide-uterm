// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of requests no handler can use.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod hosted_kit;
mod server_support;

use hosted_kit::{ask_text, Home};
use serde_json::{json, Value};
use server_support::{config, golden, TestServer};

#[tokio::test]
async fn what_no_handler_can_use_is_refused_and_changes_nothing() {
    let home = Home::new();
    let server = home
        .serve(
            "[auth]\napi_keys_enabled = true\n\
             [[sessions]]\nsession_id = \"s1\"\nauto_start = false\n",
        )
        .await;
    let corpus = golden("security_requests");
    let cases = corpus["unusable"].as_array().unwrap();
    assert_eq!(cases.len(), 27);
    let bearer = format!("Bearer {}", server.token);
    for case in cases {
        let name = &case["name"];
        let (method, path) = (
            case["method"].as_str().unwrap(),
            case["path"].as_str().unwrap(),
        );
        let headers = [("authorization", bearer.as_str())];
        let body = case["body"].as_str().unwrap_or_default();
        let (status, _, body) = ask_text(&server.url, method, path, &headers, body).await;
        assert_eq!(case["status"], status, "{name}: {body}");
        let answer: Value = serde_json::from_str(&body).unwrap();
        if !case["detail"].is_null() {
            assert_eq!(answer, json!({"detail": case["detail"]}), "{name}");
        }
        let (_, sessions) = server.call("GET", "/api/sessions", None).await;
        let ids: Value = sessions
            .as_array()
            .unwrap()
            .iter()
            .map(|session| session["session_id"].clone())
            .collect();
        assert_eq!(ids, case["sessions"], "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn a_fan_out_body_must_be_an_object() {
    let server = TestServer::start(config()).await;
    let token = &server.tokens.admin;
    let group = json!({"name": "g", "worker_ids": []});
    let made = server
        .send("POST", "/api/fanout/groups", token, Some(&group))
        .await;
    assert!(made.status < 300, "{}", made.body);
    let made = made.json();
    let id = made["group_id"].as_str().unwrap();
    let refused = golden("fanout_routes")["malformed_body"].take();
    assert_eq!(refused.as_object().unwrap().len(), 3);
    for (route, path) in [
        ("create", "/api/fanout/groups".to_owned()),
        ("send", format!("/api/fanout/groups/{id}/send")),
        ("grant", format!("/api/fanout/groups/{id}/grants")),
    ] {
        for body in [json!([]), json!(null), json!("x"), json!(7)] {
            let reply = server.send("POST", &path, token, Some(&body)).await;
            let seen = json!({"status": reply.status, "body": reply.json()});
            assert_eq!(seen, refused[route], "{route}: {body}");
        }
    }
}
