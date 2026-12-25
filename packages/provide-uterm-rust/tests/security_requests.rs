// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of what requests make of what they are given: a
//! quick connect's credentials, a tunnel's lifetime, and what no handler can
//! use.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod hosted_kit;
mod server_support;

use hosted_kit::{ask_text, Home};
use provide_uterm::connectors::build;
use serde_json::{json, Value};
use server_support::{config, golden, TestServer};

/// Every text in `given` that `shown` has something else for.
fn hidden<'a>(given: &'a Value, shown: &Value, found: &mut Vec<&'a str>) {
    match given {
        Value::Object(map) => {
            for (key, value) in map {
                hidden(value, &shown[key], found);
            }
        }
        Value::Array(list) if shown.is_string() => {
            found.extend(list.iter().filter_map(Value::as_str));
        }
        Value::String(text) if given != shown => found.push(text),
        _ => {}
    }
}

#[tokio::test]
async fn a_quick_connect_signs_in_with_what_it_was_given() {
    let server = TestServer::start(config()).await;
    let corpus = golden("security_requests");
    let cases = corpus["quick_connect"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let name = &case["name"];
        let (token, body) = (&server.tokens.operator, &case["payload"]);
        let made = server.send("POST", "/api/connect", token, Some(body)).await;
        assert_eq!(made.status, 200, "{name}: {}", made.body);
        let answer = made.json();
        let id = answer["session_id"].as_str().unwrap();
        let registry = &server.server.state().registry;
        let definition = registry.definition(id).await.unwrap();
        let kept = Value::Object(definition.connector_config.0.clone());
        assert_eq!(kept, case["connector_config"], "{name}");

        // Nothing shows a value the reference masks. `Debug` has the names.
        let status = server.get(&format!("/api/sessions/{id}"), token).await;
        assert_eq!(status.status, 200);
        let printed = format!("{definition:?}");
        let config = &definition.connector_config;
        assert_eq!(
            format!("{config:?}"),
            format!(
                "{:?}",
                config.0.keys().collect::<std::collections::BTreeSet<_>>()
            )
        );
        let mut secrets = Vec::new();
        hidden(&kept, &case["shown"], &mut secrets);
        // Single letters are in every text there is.
        for secret in secrets.into_iter().filter(|secret| secret.len() > 1) {
            for text in [&made.body, &status.body, &printed] {
                assert!(!text.contains(secret), "{name}: {text}");
            }
        }
        if let Some(shown) = case["shown"]["url"].as_str() {
            let connector = build(id, "S", "websocket", kept.as_object().unwrap()).unwrap();
            let analysis = connector.analysis();
            assert!(analysis.contains(shown), "{analysis}");
        }
    }
}

#[tokio::test]
async fn a_tunnel_lives_as_long_as_it_was_asked_to_within_bounds() {
    let server = TestServer::start(config()).await;
    let corpus = golden("security_requests");
    let cases = corpus["tunnel_ttl"].as_array().unwrap();
    assert_eq!(cases.len(), 15);
    for case in cases {
        let name = &case["name"];
        let body: Value = serde_json::from_str(case["body"].as_str().unwrap()).unwrap();
        let token = &server.tokens.admin;
        let made = server
            .send("POST", "/api/tunnels", token, Some(&body))
            .await;
        assert_eq!(case["status"], made.status, "{name}: {}", made.body);
        let answer = made.json();
        assert_eq!(
            case["detail"],
            *answer.get("detail").unwrap_or(&Value::Null),
            "{name}"
        );
        if let Some(lifetime) = case["lifetime_s"].as_f64() {
            let id = answer["tunnel_id"].as_str().unwrap();
            let record = server.server.state().tunnels.get_token(id).unwrap();
            let lives = record.expires_at - record.created_at;
            assert!((lives - lifetime).abs() < 1e-3, "{name}: {lives}");
        }
    }
}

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
