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

fn ids(sessions: &Value) -> Value {
    let sessions = sessions.as_array().unwrap().iter();
    sessions.map(|s| s["session_id"].clone()).collect()
}

/// Whether an answer is not the recorded one, and how.
fn differs(case: &Value, status: u16, body: &str, sessions: &Value) -> Option<String> {
    let answer: Value = serde_json::from_str(body).unwrap_or_default();
    let as_told = case["detail"].is_null() || answer == json!({"detail": case["detail"]});
    let is_same = case["status"] == status && as_told && case["sessions"] == *sessions;
    (!is_same).then(|| format!("{}: {status} {body} leaves {sessions}", case["name"]))
}

/// The row that deletes the session, as it stopped long ago, is replayed below.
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
    let cases = cases.iter().filter(|case| case["sessions"] != json!([]));
    assert_eq!(cases.clone().count(), 156);
    let bearer = format!("Bearer {}", server.token);
    let members = json!({"name": "g", "worker_ids": ["s1"]});
    let (_, group) = server
        .call("POST", "/api/fanout/groups", Some(members))
        .await;
    let group = group["group_id"].as_str().unwrap();
    let mut differ = Vec::new();
    for case in cases {
        let mut case = case.clone();
        if case["name"] == "a key lifetime as text" {
            // The lifetime will do, but this server's own login has no tenant
            // to make a key for.
            let refused = "an API key belongs to the tenant of whoever creates it, \
                           and this login has no tenant";
            (case["status"], case["detail"]) = (json!(403), json!(refused));
        }
        let method = case["method"].as_str().unwrap();
        let path = case["path"].as_str().unwrap().replace("{group}", group);
        let headers = [("authorization", bearer.as_str())];
        let body = case["body"].as_str().unwrap_or_default();
        let (status, _, body) = ask_text(&server.url, method, &path, &headers, body).await;
        let (_, sessions) = server.call("GET", "/api/sessions", None).await;
        differ.extend(differs(&case, status, &body, &ids(&sessions)));
    }
    assert!(differ.is_empty(), "{differ:#?}");
    server.stop().await;
}

/// A filter that lets everything through would delete a session that stopped
/// long ago.
#[tokio::test]
async fn a_bulk_delete_by_what_is_no_age_deletes_nothing() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    server.registry.set_stopped_at("s1", 1.0);
    let token = &server.tokens.admin;
    let bearer = format!("Bearer {token}");
    let corpus = golden("security_requests");
    let cases = corpus["unusable"].as_array().unwrap();
    let cases = cases.iter().filter(|case| case["method"] == "DELETE");
    assert_eq!(cases.clone().count(), 13);
    for case in cases {
        let headers = [("authorization", bearer.as_str())];
        let (path, body) = (case["path"].as_str(), case["body"].as_str());
        let asked = ask_text(
            &server.base_url,
            "DELETE",
            path.unwrap(),
            &headers,
            body.unwrap(),
        );
        let (status, _, body) = asked.await;
        let sessions = server.get("/api/sessions", token).await.json();
        assert_eq!(differs(case, status, &body, &ids(&sessions)), None);
    }
    server.stop().await;
}

#[tokio::test]
async fn a_fan_out_body_must_be_an_object() {
    let server = TestServer::start(config()).await;
    let token = &server.tokens.admin;
    server.add_session("s1", None, "public");
    let group = json!({"name": "g", "worker_ids": ["s1"]});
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

/// Limits of this port. Zero is a time like any other.
#[tokio::test]
async fn a_fan_out_field_has_a_range() {
    let server = TestServer::start(config()).await;
    let token = &server.tokens.admin;
    server.add_session("s1", None, "public");
    let whole = "must be a whole number from 0 to 600000";
    for (key, value, refusal) in [
        ("quiesce_ms", json!(0), None),
        ("max_response_ms", json!(600_000), None),
        ("max_response_ms", json!(600_001), Some(whole)),
        ("quiesce_ms", json!(-1), Some(whole)),
        ("quiesce_ms", json!(i64::MAX - 1), Some(whole)),
        ("divergence_threshold", json!(1), None),
        (
            "divergence_threshold",
            json!(1.5),
            Some("must be a number from 0 to 1"),
        ),
        ("name", json!("é".repeat(200)), None),
        (
            "name",
            json!("é".repeat(201)),
            Some("must be a string of at most 200 characters"),
        ),
        (
            "worker_ids",
            json!(["../x"]),
            Some("must be a list of session ids"),
        ),
    ] {
        let mut body = json!({"name": "g", "worker_ids": ["s1"]});
        body[key] = value;
        let made = server
            .send("POST", "/api/fanout/groups", token, Some(&body))
            .await;
        let status = if refusal.is_some() { 422 } else { 200 };
        assert_eq!(made.status, status, "{body}: {}", made.body);
        if let Some(refusal) = refusal {
            assert_eq!(made.json(), json!({"detail": format!("{key} {refusal}")}));
        }
    }
    let group = json!({"name": "g", "worker_ids": ["s1"], "quiesce_ms": 5});
    let made = server
        .send("POST", "/api/fanout/groups", token, Some(&group))
        .await;
    let id = made.json()["group_id"].as_str().unwrap().to_owned();
    let send = json!({"data": "ls", "quiesce_ms": 0, "max_response_ms": 0});
    let path = format!("/api/fanout/groups/{id}/send");
    let sent = server.send("POST", &path, token, Some(&send)).await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    server.stop().await;
}
