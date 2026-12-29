// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The session routes: listing, creating, changing, reading. Go:
//! `routes_sessions_test.go`, `routes_api_test.go`, `annotate_publish_test.go`.

#![cfg(test)]

mod server_sessions_support;
mod server_support;

use std::collections::{BTreeMap, BTreeSet};

use provide_uterm::server::{is_valid_route_id, RegistryError, SessionLifecycle};
use provide_uterm::serverconfig::UtermServerConfig;
use provide_uterm::tunnel::TokenRecord;
use serde_json::{json, Value};
use server_sessions_support::{connect_worker, data, refused, start_hub, SecretGate};
use server_support::{config, golden, object, session, token, TestServer};

/// The reference's routes in these groups. Recorded from the repository root
/// with (the stubs stand in for the built frontend):
///
/// ```text
/// uv run python -c "
/// from provide.uterm.server import app, default_server_config
/// from provide.uterm.server.app import factory_impl
/// app._validate_frontend_assets = lambda *a, **k: None
/// factory_impl.mount_frontend_assets = lambda *a, **k: None
/// for route in app.create_server_app(default_server_config()).routes:
///     contexts = getattr(route, 'effective_route_contexts', lambda: [route])()
///     for one in contexts:
///         print(sorted(getattr(one, 'methods', None) or []), one.path)"
/// ```
///
/// Run it with `HOME` and `UTERM_DEV_TOKEN_PATH` in a scratch directory: the
/// default configuration writes its token there.
const ROUTES: [(&str, &str); 39] = [
    ("GET", "/api/sessions"),
    ("POST", "/api/sessions"),
    ("DELETE", "/api/sessions"),
    ("GET", "/api/sessions/x"),
    ("PATCH", "/api/sessions/x"),
    ("DELETE", "/api/sessions/x"),
    ("POST", "/api/sessions/x/connect"),
    ("POST", "/api/sessions/x/disconnect"),
    ("POST", "/api/sessions/x/restart"),
    ("POST", "/api/sessions/x/mode"),
    ("POST", "/api/sessions/x/clear"),
    ("POST", "/api/sessions/x/annotate"),
    ("POST", "/api/sessions/x/analyze"),
    ("GET", "/api/sessions/x/snapshot"),
    ("GET", "/api/sessions/x/events"),
    ("GET", "/api/sessions/x/events/watch"),
    ("GET", "/api/sessions/x/events/stream"),
    ("GET", "/api/previous-sessions"),
    ("GET", "/api/previous-sessions/x"),
    ("PATCH", "/api/previous-sessions/x"),
    ("GET", "/api/profiles"),
    ("POST", "/api/profiles"),
    ("GET", "/api/profiles/x"),
    ("PUT", "/api/profiles/x"),
    ("DELETE", "/api/profiles/x"),
    ("POST", "/api/profiles/x/connect"),
    ("GET", "/api/metrics"),
    ("GET", "/api/metrics/prometheus"),
    ("GET", "/api/fanout/groups"),
    ("POST", "/api/fanout/groups"),
    ("DELETE", "/api/fanout/groups/x"),
    ("POST", "/api/fanout/groups/x/send"),
    ("POST", "/api/fanout/groups/x/grants"),
    ("GET", "/app/"),
    ("GET", "/app/connect"),
    ("GET", "/app/session/x"),
    ("GET", "/app/operator/x"),
    ("GET", "/app/replay/x"),
    ("GET", "/app/inspect/x"),
];

#[tokio::test]
async fn every_route_of_the_reference_exists_and_needs_a_caller() {
    let server = TestServer::start(config()).await;
    let mut methods: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (method, path) in ROUTES {
        let reply = server.send(method, path, "", None).await;
        refused(&reply, 401, "authentication required");
        assert!(methods.entry(path).or_default().insert(method));
    }
    // No method beside them: what is allowed is the listing's.
    for (path, allowed) in methods {
        let reply = server.send("QUERY", path, &server.tokens.admin, None).await;
        refused(&reply, 405, "Method Not Allowed");
        let allowed: Vec<&str> = allowed.into_iter().collect();
        assert_eq!(reply.header("allow"), Some(allowed.join(", ").as_str()));
    }
    server.stop().await;
}

/// The `apiroutes` recording's methods, for the paths that are this group's.
#[tokio::test]
async fn recorded_methods() {
    let server = TestServer::start(config()).await;
    let mut replayed = 0;
    for case in golden("apiroutes")["allowed"].as_array().unwrap() {
        let path = case["path"].as_str().unwrap();
        if path.contains("webhooks") || path.contains("tunnels") || path == "/api/sessions/a.b" {
            continue;
        }
        let reply = server.send("QUERY", path, &server.tokens.admin, None).await;
        let methods = case["methods"].as_array().unwrap();
        let methods: Vec<&str> = methods.iter().filter_map(Value::as_str).collect();
        if methods.is_empty() {
            assert_eq!(reply.status, 404, "{path}");
        } else {
            assert_eq!(
                reply.header("allow"),
                Some(methods.join(", ").as_str()),
                "{path}"
            );
        }
        replayed += 1;
    }
    assert_eq!(replayed, 7);
    server.stop().await;
}

fn mask(value: &mut Value, recorded: &Value) {
    match (value, recorded) {
        (value, Value::String(mark)) if mark == "<volatile>" => *value = recorded.clone(),
        (Value::Object(fields), Value::Object(recorded)) => {
            for (name, value) in fields {
                mask(value, recorded.get(name).unwrap_or(&Value::Null));
            }
        }
        (Value::Array(items), Value::Array(recorded)) => {
            for (item, recorded) in items.iter_mut().zip(recorded) {
                mask(item, recorded);
            }
        }
        _ => {}
    }
}

/// The recorded probes that need the session routes.
#[tokio::test]
async fn recorded_probes() {
    let mut config = config();
    config.sessions = UtermServerConfig::default().sessions;
    let server = TestServer::start(config).await;
    let mut replayed = 0;
    for probe in golden("serverhttp")["probes"].as_array().unwrap() {
        let path = probe["path"].as_str().unwrap();
        if !path.starts_with("/api/sessions") {
            continue;
        }
        let authorization = match probe["auth"].as_str().unwrap() {
            "none" => None,
            "token" => Some(format!("Bearer {}", server.tokens.admin)),
            "bad" => Some("Bearer not.a.token".to_owned()),
            "bare" => Some("Bearer".to_owned()),
            "basic" => Some(format!("Basic {}", server.tokens.admin)),
            other => panic!("unknown auth {other}"),
        };
        let headers: Vec<(&str, &str)> = authorization
            .iter()
            .map(|value| ("Authorization", value.as_str()))
            .collect();
        let method = probe["method"].as_str().unwrap();
        let reply = server.raw(method, path, &headers, "").await;
        let id = &probe["id"];
        assert_eq!(json!(reply.status), probe["status"], "{id}");
        for (name, value) in probe["headers"].as_object().unwrap() {
            assert_eq!(reply.header(name), value.as_str(), "{id} {name}");
        }
        let mut body = reply.json();
        mask(&mut body, &probe["body"]);
        // As text, so that the order of the keys counts too.
        assert_eq!(body.to_string(), probe["body"].to_string(), "{id}");
        replayed += 1;
    }
    assert_eq!(replayed, 9);
    server.stop().await;
}

fn ids(reply: &server_support::Reply) -> Vec<String> {
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body = reply.json();
    let sessions = body.as_array().unwrap().iter();
    let id = |session: &Value| session["session_id"].as_str().unwrap().to_owned();
    sessions.map(id).collect()
}

#[tokio::test]
async fn a_listing_holds_what_the_caller_may_read_filtered_and_paged() {
    let server = TestServer::start(config()).await;
    let admin = server.tokens.admin.clone();
    for (id, name, tags, visibility) in [
        ("a1", "Zebra", vec!["red"], "public"),
        ("b2", "Yak", vec!["blue"], "public"),
        ("c3", "Xerus", vec!["red", "blue"], "private"),
    ] {
        let mut definition = session(id, Some("alice"), visibility);
        definition.display_name = name.to_owned();
        definition.tags = tags.into_iter().map(str::to_owned).collect();
        server.registry.insert(definition);
    }
    server.registry.set_snapshot("a1", data(json!({})));
    let sorted = |query: &str| format!("/api/sessions?sort=session_id&order=asc{query}");
    for (query, expected) in [
        ("", "a1 b2 c3"),
        ("&limit=2", "a1 b2"),
        ("&limit=2&offset=2", "c3"),
        ("&offset=99999999999999999999999", ""),
        ("&connector_type=nope", ""),
        ("&connector_type=shell", "a1 b2 c3"),
        ("&visibility=private", "c3"),
        ("&state=running", ""),
        ("&state=stopped", "a1 b2 c3"),
        // Any of the tags will do.
        ("&tag=red", "a1 c3"),
        ("&tag=red&tag=blue", "a1 b2 c3"),
        ("&tag=green", ""),
        ("&q=YAK", "b2"),
        ("&q=blue", "b2 c3"),
        ("&q=A1", "a1"),
        ("&q=", "a1 b2 c3"),
    ] {
        let reply = server.get(&sorted(query), &admin).await;
        assert_eq!(ids(&reply).join(" "), expected, "{query}");
    }
    let reply = server.get("/api/sessions?sort=display_name", &admin).await;
    assert_eq!(ids(&reply), ["a1", "b2", "c3"], "newest or last first");
    let reply = server.get(&sorted(""), &server.tokens.viewer).await;
    assert_eq!(ids(&reply), ["a1", "b2"]);
    let alice = token("alice", "viewer", json!({}));
    assert_eq!(ids(&server.get(&sorted(""), &alice).await).len(), 3);
    for query in ["limit=0", "limit=201", "limit=x", "offset=-1"] {
        let reply = server.get(&format!("/api/sessions?{query}"), &admin).await;
        assert_eq!(reply.status, 422, "{query}");
    }
    let long = "x".repeat(201);
    let reply = server.get(&format!("/api/sessions?q={long}"), &admin).await;
    assert_eq!(reply.status, 422);
    server.stop().await;
}

#[tokio::test]
async fn whoever_may_create_a_session_owns_it() {
    let server = TestServer::start(config()).await;
    let tokens = &server.tokens;
    let post = |token: &str, body: Value| {
        let token = token.to_owned();
        let server = &server;
        async move {
            server
                .send("POST", "/api/sessions", &token, Some(&body))
                .await
        }
    };
    let shell = |id: &str| json!({"session_id": id, "connector_type": "shell"});
    refused(
        &post(&tokens.viewer, json!({})).await,
        403,
        "insufficient privileges",
    );
    let reply = post(&tokens.admin, shell("s1")).await;
    assert_eq!(
        (reply.status, &reply.json()["session_id"]),
        (200, &json!("s1"))
    );
    // An admin may leave it without an owner, an operator may not.
    assert_eq!(reply.json()["owner"], Value::Null);
    assert_eq!(
        post(&tokens.operator, shell("s2")).await.json()["owner"],
        "oper1"
    );
    for owner in [json!("oper1"), Value::Null] {
        let mut body = shell("s3");
        body["owner"] = owner;
        let reply = post(&tokens.operator, body).await;
        assert_eq!(reply.json()["owner"], "oper1");
        server
            .send("DELETE", "/api/sessions/s3", &tokens.admin, None)
            .await;
    }
    for owner in [json!("someone"), json!(1), json!(["oper1"]), json!("")] {
        let mut body = shell("s4");
        body["owner"] = owner;
        let reply = post(&tokens.operator, body).await;
        refused(&reply, 403, "owner must match authenticated subject");
    }
    refused(
        &post(&tokens.admin, shell("s1")).await,
        409,
        "session already exists: s1",
    );
    for body in [
        json!({"session_id": "../x"}),
        json!({"session_id": 7, "tags": 3}),
    ] {
        assert_eq!(post(&tokens.admin, body).await.status, 422);
    }
    for body in ["", "[]", "{", "null", "7", "\"s\""] {
        let bearer = format!("Bearer {}", tokens.admin);
        let headers = [("Authorization", bearer.as_str())];
        let reply = server.raw("POST", "/api/sessions", &headers, body).await;
        assert_eq!(reply.status, 422, "{body:?}");
    }
    // Why it failed is for the log.
    let cause = "connect: password hunter2 refused"; // pragma: allowlist secret
    server
        .registry
        .fail_next(RegistryError::Internal(cause.to_owned()));
    let reply = post(&tokens.admin, shell("s9")).await;
    assert_eq!(reply.status, 500);
    assert!(!reply.body.contains("hunter2"), "{}", reply.body);
    server.stop().await;
}

#[tokio::test]
async fn a_session_is_changed_and_controlled() {
    let server = TestServer::start(config()).await;
    let admin = server.tokens.admin.clone();
    server.add_session("s1", Some("oper1"), "public");
    let send = |method: &'static str, path: &str, token: &str, body: Value| {
        let (path, token) = (format!("/api/sessions/{path}"), token.to_owned());
        let server = &server;
        async move { server.send(method, &path, &token, Some(&body)).await }
    };
    let owner = server.tokens.operator.clone();
    let reply = send("PATCH", "s1", &owner, json!({"display_name": "x"})).await;
    assert_eq!(
        (reply.status, &reply.json()["display_name"]),
        (200, &json!("x"))
    );
    // Giving a session away would let anyone plant one on someone else.
    let give = json!({"owner": "alice"});
    let reply = send("PATCH", "s1", &owner, give.clone()).await;
    refused(&reply, 403, "admin privileges required to reassign owner");
    assert_eq!(
        send("PATCH", "s1", &admin, give).await.json()["owner"],
        "alice"
    );
    let reply = send("PATCH", "s1", &admin, json!({"visibility": "secret"})).await;
    assert_eq!(reply.status, 422);
    refused(
        &send("PATCH", "ghost", &admin, json!({})).await,
        404,
        "unknown session: ghost",
    );
    for (path, state) in [
        ("connect", "running"),
        ("disconnect", "stopped"),
        ("restart", "running"),
        ("clear", "running"),
    ] {
        let path = format!("/api/sessions/s1/{path}");
        let reply = server.send("POST", &path, &admin, None).await;
        assert_eq!(reply.json()["lifecycle_state"], state, "{path}");
    }
    let mode = |mode: Value| json!({"input_mode": mode});
    let reply = send("POST", "s1/mode", &admin, mode(json!("hijack"))).await;
    assert_eq!(reply.json()["input_mode"], "hijack");
    for bad in [mode(json!(" hijack ")), mode(json!("")), json!({})] {
        let reply = send("POST", "s1/mode", &admin, bad).await;
        refused(&reply, 422, "input_mode must be 'open' or 'hijack'");
    }
    let reply = send("POST", "s1/mode", &admin, mode(json!(1))).await;
    assert_eq!(reply.json()["detail"][0]["type"], "string_type");
    let reply = server
        .send("DELETE", "/api/sessions/s1", &admin, None)
        .await;
    assert_eq!((reply.status, reply.json()), (200, json!({"ok": true})));
    let reply = server.get("/api/sessions/s1", &admin).await;
    refused(&reply, 404, "unknown session: s1");
    server.stop().await;
}

#[test]
fn ids_are_those_of_the_shared_table() {
    let golden = golden("apiroutes");
    let mut judged = 0;
    for row in golden["matches"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        for (prefix, name) in [
            ("/api/sessions/", "session_id"),
            ("/api/profiles/", "profile_id"),
        ] {
            let Some(id) = path.strip_prefix(prefix).filter(|id| !id.contains('/')) else {
                continue;
            };
            // Matched before it is decoded there.
            let is_valid = is_valid_route_id(name, id);
            assert_eq!(is_valid, !row["operation"].is_null(), "{path:?}");
            judged += 1;
        }
    }
    assert_eq!(judged, 26);
}

/// The shared route table's rule for sessions, which is that of the pages and of
/// previous sessions too but for its text, the one for profiles, and none for
/// fan-out groups.
#[tokio::test]
async fn each_route_has_the_references_rule_for_ids() {
    let server = TestServer::start(config()).await;
    let (most, more) = ("a".repeat(64), "a".repeat(65));
    let mut judged = 0;
    for (method, path) in ROUTES {
        let Some((before, after)) = path.split_once("/x") else {
            continue;
        };
        let statuses = if path.contains("fanout") {
            [404; 5]
        } else if path.starts_with("/app/") || path.contains("previous") {
            [404, 404, 404, 422, 422]
        } else if path.contains("profiles") {
            // There is no store, which is found out once the id is accepted.
            [503, 422, 422, 422, 422]
        } else if path.starts_with("/api/sessions/") {
            [404, 404, 404, 422, 422]
        } else {
            [404, 422, 422, 422, 422]
        };
        let ids = [most.as_str(), &more, "%C3%A9", "a.b", "a%0A"];
        for (id, status) in ids.into_iter().zip(statuses) {
            let target = format!("{before}/{id}{after}");
            let body = match path.rsplit('/').next() {
                Some("mode") => json!({"input_mode": "open"}),
                _ => json!({}),
            };
            let reply = server
                .send(method, &target, &server.tokens.admin, Some(&body))
                .await;
            assert_eq!(reply.status, status, "{method} {target}: {}", reply.body);
            // The table's guard says one sentence, FastAPI gives a list.
            if status == 422 {
                let listed = path.starts_with("/app/") || path.contains("previous");
                assert_eq!(
                    reply.json()["detail"].is_array(),
                    listed,
                    "{method} {target}"
                );
            }
            judged += 1;
        }
    }
    assert_eq!(judged, 27 * 5);
    server.stop().await;
}

#[tokio::test]
async fn unsafe_ids_name_nothing() {
    let server = TestServer::start(config()).await;
    let long = "a".repeat(300);
    for id in [
        "bad!id", "a.b", "..", "a%2fb", "a%00b", "%ff", "a%0ab", &long,
    ] {
        for path in [
            "",
            "/snapshot",
            "/events",
            "/events/watch",
            "/events/stream",
        ] {
            let path = format!("/api/sessions/{id}{path}");
            let status = server.get(&path, &server.tokens.admin).await.status;
            assert_eq!(status, 422, "{path}");
        }
    }
    assert_eq!(server.registry.calls().len(), 0);
    server.stop().await;
}

#[tokio::test]
async fn an_analysis_is_the_connectors_text() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let path = "/api/sessions/s1/analyze";
    let analyze = || server.send("POST", path, &server.tokens.viewer, None);
    let offline = json!({"session_id": "s1", "analysis": "connector offline"});
    assert_eq!(analyze().await.json(), offline);
    let result = json!({"analysis": "looks fine", "raw": "internal"});
    server.registry.set_snapshot("s1", object(result));
    let expected = json!({"session_id": "s1", "analysis": "looks fine"});
    assert_eq!(analyze().await.json(), expected);
    server.stop().await;
}

/// Go `TestSessionAnnotate`, `TestAnnotatePublishes…`.
#[tokio::test]
async fn an_annotation_is_recorded_then_published() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let admin = server.tokens.admin.clone();
    let path = "/api/sessions/s1/annotate";
    let annotate = |body: Value| {
        let (server, admin) = (&server, admin.clone());
        async move { server.send("POST", path, &admin, Some(&body)).await }
    };
    // Without a worker the hub keeps no events.
    let reply = annotate(json!({"label": "note", "severity": "warning"})).await;
    assert_eq!((reply.status, &reply.json()["seq"]), (200, &json!(0)));
    connect_worker(&server.server, "s1").await;
    let watcher = server.server.state().hub.event_bus().unwrap();
    let events = watcher.watch("s1", None, None).unwrap();
    let secret = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
    let body = json!({"label": " deploy ", "description": format!("key {secret}")});
    let reply = annotate(body).await;
    let event = server_support::within(events.recv()).await;
    let provide_uterm::hub::Delivery::Event(event) = event else {
        panic!("closed");
    };
    assert_eq!(event["type"], "annotation");
    assert_eq!(event["seq"], reply.json()["seq"]);
    assert_eq!(event["data"]["label"], "deploy");
    assert_eq!(event["data"]["severity"], "info");
    assert_eq!(event["data"]["principal"], "admin1");
    assert!(!event["data"].to_string().contains(secret), "{event:?}");
    for body in [json!({}), json!({"label": "  "}), json!({"label": ""})] {
        refused(&annotate(body).await, 422, "label is required");
    }
    let reply = annotate(json!({"label": "x", "severity": "nope"})).await;
    refused(&reply, 400, "invalid severity: nope");
    server.stop().await;
}

#[tokio::test]
async fn a_bulk_delete_takes_what_the_filter_names() {
    let server = TestServer::start(config()).await;
    let admin = server.tokens.admin.clone();
    for token in [&server.tokens.viewer, &server.tokens.operator] {
        let body = json!({"filter": {}});
        let reply = server.send("DELETE", "/api/sessions", token, Some(&body));
        refused(&reply.await, 403, "insufficient role privileges");
    }
    let golden = golden("bulkdelete");
    let sessions = golden["sessions"].as_array().unwrap();
    let cases = golden["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 44);
    let bearer = format!("Bearer {admin}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
    ];
    for case in cases {
        let name = &case["name"];
        let now = std::time::SystemTime::now();
        let now = now.duration_since(std::time::UNIX_EPOCH).unwrap();
        let mut order = Vec::new();
        for session in sessions {
            let id = session["session_id"].as_str().unwrap();
            order.push(json!(id));
            server.add_session(id, None, "public");
            let state = session["state"].as_str().and_then(SessionLifecycle::parse);
            server.registry.set_lifecycle(id, state.unwrap());
            if let Some(ago) = session["stopped_ago_s"].as_f64() {
                let stopped = now.as_secs_f64() - ago;
                server.registry.set_stopped_at(id, stopped);
            }
        }
        let body = case["body"].as_str().unwrap();
        let reply = server.raw("DELETE", "/api/sessions", &headers, body).await;
        assert_eq!(
            json!(reply.status),
            case["status"],
            "{name}: {}",
            reply.body
        );
        if case["detail"].is_string() {
            assert_eq!(reply.json()["detail"], case["detail"], "{name}");
        }
        assert_eq!(reply.json()["deleted"], case["deleted"], "{name}");
        let left = ids(&server.get("/api/sessions", &admin).await);
        order.retain(|id| left.iter().any(|left| json!(left) == *id));
        assert_eq!(json!(order), case["left"], "{name}");
    }
    server.stop().await;
}

/// A long poll takes no more than the route's own bounds: 30 s, 200 events,
/// a pattern of 200 characters. The reference's client promised more.
#[tokio::test]
async fn a_long_polls_bounds_are_the_routes() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let watch = |query: String| {
        let (server, path) = (&server, format!("/api/sessions/s1/events/watch?{query}"));
        async move { server.get(&path, &server.tokens.viewer).await }
    };
    for (query, status) in [
        ("timeout_ms=30000".to_owned(), 200),
        ("timeout_ms=30001".to_owned(), 422),
        ("timeout_ms=100".to_owned(), 200),
        ("timeout_ms=99".to_owned(), 422),
        ("max_events=200".to_owned(), 200),
        ("max_events=201".to_owned(), 422),
        ("max_events=0".to_owned(), 422),
        (format!("pattern={}", "a".repeat(200)), 200),
        (format!("pattern={}", "a".repeat(201)), 422),
        (format!("event_types={}", "a".repeat(500)), 200),
        (format!("event_types={}", "a".repeat(501)), 422),
    ] {
        assert_eq!(watch(query.clone()).await.status, status, "{query}");
    }
    let calls = server.registry.calls().len();
    // Refused before it waits: malformed, and one that would blow up.
    for pattern in ["(", "[", "(a%2B)%2B%24", "(.*)*x"] {
        let reply = watch(format!("pattern={pattern}")).await;
        assert_eq!(reply.status, 422, "{pattern}: {}", reply.body);
        let path = format!("/api/sessions/s1/events/stream?pattern={pattern}");
        assert_eq!(server.get(&path, &server.tokens.viewer).await.status, 422);
    }
    assert_eq!(server.registry.calls().len(), calls);
    server.stop().await;
}

#[tokio::test]
async fn events_are_the_registrys_latest() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    for seq in 1..=3 {
        server
            .registry
            .push_event("s1", object(json!({"seq": seq})));
    }
    let reply = server
        .get("/api/sessions/s1/events?limit=2", &server.tokens.viewer)
        .await;
    assert_eq!(reply.json(), json!([{"seq": 2}, {"seq": 3}]));
    for limit in ["0", "501", "x"] {
        let path = format!("/api/sessions/s1/events?limit={limit}");
        assert_eq!(server.get(&path, &server.tokens.viewer).await.status, 422);
    }
    server.stop().await;
}

#[tokio::test]
async fn a_screen_is_shown_as_the_caller_may_see_it() {
    let gate = |fail: bool| {
        move |hub: &mut provide_uterm::hub::TermHubConfig| {
            hub.output_policy_gate = Some(std::sync::Arc::new(SecretGate { fail }));
        }
    };
    let path = "/api/sessions/s1/snapshot";
    let server = start_hub(config(), gate(false)).await;
    server.add_session("s1", None, "public");
    let viewer = &server.tokens.viewer;
    let admin = &server.tokens.admin;
    assert_eq!(server.get(path, viewer).await.json(), Value::Null);
    // The connector's own screen, while no worker has shown one.
    let screen = json!({"type": "snapshot", "screen": "connector secret", "ts": 1.0});
    server.registry.set_snapshot("s1", object(screen));
    let shown = server.get(path, viewer).await.json();
    assert_eq!(shown["screen"], "connector [REDACTED]");
    assert_eq!(shown["snapshot_source"], "cache");
    assert_eq!(shown["snapshot_requested"], false);
    assert!(shown["snapshot_age_ms"].as_i64().unwrap() > 0);
    assert_eq!(
        server.get(path, admin).await.json()["screen"],
        "connector secret"
    );

    let worker = connect_worker(&server.server, "s1").await;
    let hub = server.server.state().hub.clone();
    let screen = object(json!({"type": "snapshot", "screen": "live secret"}));
    hub.commit_snapshot_event("s1", &screen, &worker).unwrap();
    assert_eq!(
        server.get(path, viewer).await.json()["screen"],
        "live [REDACTED]"
    );
    assert_eq!(
        server.get(path, admin).await.json()["screen"],
        "live secret"
    );
    let waited = server
        .get(&format!("{path}?wait_ms=50"), viewer)
        .await
        .json();
    assert_eq!(waited["snapshot_requested"], true);
    assert_eq!(waited["screen"], "live [REDACTED]");
    for wait in ["-1", "10001", "x"] {
        let path = format!("{path}?wait_ms={wait}");
        assert_eq!(server.get(&path, viewer).await.status, 422);
    }
    server.stop().await;

    let server = start_hub(config(), gate(true)).await;
    server.add_session("s1", None, "public");
    let screen = json!({"type": "snapshot", "screen": "connector secret"});
    server.registry.set_snapshot("s1", object(screen));
    let reply = server.get(path, &server.tokens.viewer).await;
    refused(&reply, 503, "output policy unavailable");
    server.stop().await;
}

#[tokio::test]
async fn the_counters_in_both_formats() {
    let server = TestServer::start(config()).await;
    let reply = server.get("/api/metrics", &server.tokens.viewer).await;
    assert!(reply.json()["metrics"].is_object());
    let reply = server
        .get("/api/metrics/prometheus", &server.tokens.viewer)
        .await;
    let kind = "text/plain; version=0.0.4; charset=utf-8";
    assert_eq!(reply.header("content-type"), Some(kind));
    assert!(reply.body.contains("# TYPE "), "{}", reply.body);
    server.stop().await;
}

fn tunnel_token() -> TokenRecord {
    TokenRecord {
        worker_token_hash: "w".to_owned(),
        share_token_hash: "s".to_owned(),
        control_token_hash: "c".to_owned(),
        created_at: 0.0,
        expires_at: 1e12,
        issued_ip: None,
        tunnel_type: "terminal".to_owned(),
        share_page: "/s/s1".to_owned(),
    }
}

/// A tunnel token kept past its session would open a later one of that name.
#[tokio::test]
async fn deleting_a_session_drops_its_tunnel_token() {
    let server = TestServer::start(config()).await;
    let admin = server.tokens.admin.clone();
    let tunnels = std::sync::Arc::clone(&server.server.state().tunnels);
    for bulk in [false, true] {
        server.add_session("s1", None, "public");
        tunnels.put_token("s1", tunnel_token());
        assert!(tunnels.get_token("s1").is_some());
        let (path, body) = if bulk {
            ("/api/sessions", Some(json!({"filter": {}})))
        } else {
            ("/api/sessions/s1", None)
        };
        let reply = server.send("DELETE", path, &admin, body.as_ref()).await;
        assert_eq!(reply.status, 200);
        assert!(tunnels.get_token("s1").is_none(), "bulk {bulk}");
    }
    server.stop().await;
}
