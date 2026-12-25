// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Saved connection profiles. Go: `TestProfiles` in `routes_misc_test.go`.

#![cfg(test)]

mod server_sessions_support;
mod server_support;

use std::sync::Arc;

use provide_uterm::hub::ManualClock;
use provide_uterm::server::RegistryError;
use provide_uterm::serverconfig::FileProfileStore;
use serde_json::{json, Value};
use server_sessions_support::refused;
use server_support::{config, golden, token, Reply, TestServer};
use tempfile::TempDir;

/// A server with these profiles, whose store's clock stands at `now`.
async fn start(profiles: &Value, now: f64) -> (TestServer, TempDir) {
    let root = TempDir::new().unwrap();
    std::fs::write(root.path().join("profiles.json"), profiles.to_string()).unwrap();
    let store = FileProfileStore::new(root.path(), Arc::new(ManualClock::new(now)));
    let build = |builder: provide_uterm::server::ServerBuilder| builder.profiles(Arc::new(store));
    (TestServer::start_with(config(), build).await, root)
}

fn who(subject: &str, role: &str) -> String {
    token(subject, role, json!({}))
}

fn visible(reply: &Reply) -> Value {
    let profiles = reply.json();
    let profiles = profiles.as_array().unwrap().iter();
    profiles
        .map(|profile| profile["profile_id"].clone())
        .collect()
}

#[tokio::test]
async fn recorded_listings_and_updates() {
    let golden = golden("profiles");
    let now = golden["updated_at"].as_f64().unwrap();
    let mut replayed = 0;
    for case in golden["listings"].as_array().unwrap() {
        // Without an owner is how an admin lists.
        let token = match case["owner"].as_str() {
            None => who("root", "admin"),
            Some("") => continue,
            Some(owner) => who(owner, "viewer"),
        };
        let (server, _root) = start(&golden["profiles"], now).await;
        let reply = server.get("/api/profiles", &token).await;
        assert_eq!(visible(&reply), case["visible"], "{}", case["owner"]);
        server.stop().await;
        replayed += 1;
    }
    for case in golden["updates"].as_array().unwrap() {
        let (server, _root) = start(&golden["profiles"], now).await;
        let (alice, updates) = (who("alice", "viewer"), Some(&case["updates"]));
        let reply = server
            .send("PUT", "/api/profiles/p1", &alice, updates)
            .await;
        assert_eq!(
            (reply.status, &reply.json()),
            (200, &case["result"]),
            "{}",
            case["name"]
        );
        let read = server.get("/api/profiles/p1", &alice).await;
        assert_eq!(read.json(), case["result"]);
        server.stop().await;
        replayed += 1;
    }
    assert_eq!(replayed, 4 + 12);
}

/// p1 is alice's own, p2 alice's shared, p3 bob's own.
#[tokio::test]
async fn who_may_use_and_change_a_profile() {
    let golden = golden("profiles");
    let (server, _root) = start(&golden["profiles"], 0.0).await;
    let send = |method: &'static str, path: &str, token: &str| {
        let (path, token) = (format!("/api/profiles/{path}"), token.to_owned());
        let server = &server;
        async move {
            server
                .send(method, &path, &token, Some(&json!({})))
                .await
                .status
        }
    };
    let alice = who("alice", "operator");
    let carol = who("carol", "operator");
    let root = who("root", "admin");
    let scoped = token("s", "admin", json!({"admin_session_scope": "p1"}));
    for (token, id, reads, changes) in [
        (&carol, "p1", 403, 403),
        (&scoped, "p1", 403, 403),
        (&alice, "p1", 200, 200),
        (&alice, "p3", 403, 403),
        (&carol, "p2", 200, 403),
        (&root, "p3", 200, 200),
    ] {
        assert_eq!(send("GET", id, token).await, reads, "{id}");
        let connect = format!("{id}/connect");
        assert_eq!(send("POST", &connect, token).await, reads, "{id}");
        assert_eq!(send("PUT", id, token).await, changes, "{id}");
        assert_eq!(send("DELETE", id, token).await, changes, "{id}");
    }
    // A viewer reads its own profile but opens no session with it.
    let viewer = who("bob", "viewer");
    assert_eq!(send("GET", "p4", &viewer).await, 200);
    assert_eq!(send("POST", "p4/connect", &viewer).await, 403);
    for (method, path) in [
        ("GET", "gone"),
        ("PUT", "gone"),
        ("DELETE", "gone"),
        ("POST", "gone/connect"),
    ] {
        assert_eq!(send(method, path, &root).await, 404);
        assert_eq!(send(method, path, "").await, 401);
        assert_eq!(send(method, &path.replace("gone", "a.b"), &root).await, 422);
    }
    server.stop().await;
}

#[tokio::test]
async fn a_profile_is_made_from_what_the_body_holds() {
    let (server, root) = start(&json!([]), 0.0).await;
    let operator = server.tokens.operator.clone();
    let create = |body: Value| {
        let (server, token) = (&server, operator.clone());
        async move {
            server
                .send("POST", "/api/profiles", &token, Some(&body))
                .await
        }
    };
    let made = create(json!({})).await.json();
    assert_eq!(made["name"], "Unnamed");
    assert_eq!(made["owner"], "oper1");
    assert_eq!(made["connector_type"], "ssh");
    assert_eq!(made["visibility"], "private");
    let id = made["profile_id"].as_str().unwrap();
    assert!(id.starts_with("profile-") && id.len() == 20, "{id}");
    let body = json!({
        "name": " box ", "host": " h ", "port": "2222", "username": "", "tags": [" a ", "", 7],
        "recording_enabled": 1, "visibility": "shared", "owner": "mallory", "profile_id": "x",
        "password": "hunter2", // pragma: allowlist secret
    });
    let made = create(body).await.json();
    assert_eq!(made["name"], "box");
    assert_eq!((&made["host"], &made["port"]), (&json!("h"), &json!(2222)));
    assert_eq!(
        (&made["username"], &made["tags"]),
        (&Value::Null, &json!(["a", "7"]))
    );
    assert_eq!(
        (&made["recording_enabled"], &made["owner"]),
        (&json!(true), &json!("oper1"))
    );
    // A password is asked for at each connection and never kept.
    let kept = std::fs::read_to_string(root.path().join("profiles.json")).unwrap();
    assert!(!kept.contains("hunter2") && !made.to_string().contains("hunter2"));
    for body in [
        json!({"port": "x"}),
        json!({"port": [22]}),
        json!({"port": 70000}),
        json!({"port": -1}),
        json!({"visibility": "secret"}),
        json!({"input_mode": "bogus"}),
        json!({"connector_type": "bogus"}),
    ] {
        let reply = create(body.clone()).await;
        assert_eq!(reply.status, 422, "{body}: {}", reply.body);
    }
    let viewer = &server.tokens.viewer;
    let nothing = json!({});
    let reply = server
        .send("POST", "/api/profiles", viewer, Some(&nothing))
        .await;
    refused(&reply, 403, "insufficient privileges");
    server.stop().await;
}

#[tokio::test]
async fn connecting_opens_a_session_of_the_callers_own() {
    let (server, _root) = start(&json!([]), 0.0).await;
    let operator = server.tokens.operator.clone();
    let body = json!({"name": "box", "host": "h", "port": 2222, "username": "u",
        "tags": ["t"], "recording_enabled": true, "input_mode": "hijack"});
    let reply = server
        .send("POST", "/api/profiles", &operator, Some(&body))
        .await;
    let path = format!(
        "/api/profiles/{}/connect",
        reply.json()["profile_id"].as_str().unwrap()
    );
    let password = json!({"password": "hunter2"}); // pragma: allowlist secret
    let reply = server.send("POST", &path, &operator, Some(&password)).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(!reply.body.contains("hunter2"));
    let status = reply.json();
    let id = status["session_id"].as_str().unwrap();
    assert_eq!(status["url"], format!("/app/session/{id}"));
    assert_eq!(
        (&status["owner"], &status["visibility"]),
        (&json!("oper1"), &json!("private"))
    );
    let state = server.server.state();
    let session = state.registry.definition(id).await.unwrap();
    assert!(session.auto_start && session.ephemeral);
    assert_eq!(session.recording_enabled, Some(true));
    assert_eq!(
        (session.display_name.as_str(), session.tags.as_slice()),
        ("box", &["t".to_owned()][..])
    );
    let config = session.to_value().to_json().unwrap()["connector_config"].take();
    let expected = json!({"host": "h", "port": 2222, "username": "u",
        "password": "hunter2"}); // pragma: allowlist secret
    assert_eq!(config, expected);
    server.registry.fail_next(RegistryError::EgressBlocked(
        "host is not allowed".to_owned(),
    ));
    let reply = server.send("POST", &path, &operator, Some(&password)).await;
    refused(&reply, 422, "host is not allowed");
    server.stop().await;
}

#[tokio::test]
async fn a_broken_store_does_not_say_where_it_is() {
    let (server, root) = start(&json!({"not": "a list"}), 0.0).await;
    let reply = server.get("/api/profiles", &server.tokens.admin).await;
    assert_eq!(reply.status, 500);
    let directory = root.path().file_name().unwrap().to_str().unwrap();
    assert!(!reply.body.contains(directory), "{}", reply.body);
    server.stop().await;

    let server = TestServer::start(config()).await;
    let reply = server.get("/api/profiles", &server.tokens.admin).await;
    assert_eq!(reply.status, 503);
    server.stop().await;
}
