// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The administration routes: that they exist, who may use them, and API keys.

#![cfg(test)]

mod server_support;

use provide_uterm::serverconfig::UtermServerConfig;
use serde_json::{json, Value};
use server_support::{config, golden, token, Reply, TestServer};

/// The reference's routes of this group, with the methods of each path.
///
/// Recorded from the repository root with `PYTHONPATH` naming every
/// `packages/*/src`:
///
/// ```text
/// uv run python - <<'EOF'
/// import re
/// import provide.uterm.server.app as a, provide.uterm.server.app.factory_impl as f
/// from provide.uterm.server import default_server_config
/// a._validate_frontend_assets = f.mount_frontend_assets = lambda *x, **k: None
/// c = default_server_config()
/// c.auth.mode = "jwt"; c.auth.jwt_public_key_pem = "k" * 40; c.auth.worker_bearer_token = "w" * 40
/// def walk(routes, pre=""):
///     for r in routes:
///         if hasattr(r, "original_router"):
///             yield from walk(r.original_router.routes, pre + (r.include_context.prefix or ""))
///         else:
///             yield from ((m, pre + r.path) for m in getattr(r, "methods", None) or ())
/// for m, p in sorted(set(walk(f.create_server_app(c).routes))):
///     if re.search(r"/keys|approvals|webhooks|viewers/|/recording", p): print(m, p)
/// EOF
/// ```
///
/// It also lists every method for `/webhooks`: those not here are the
/// reference's own 405 answer.
const ROUTES: [(&str, &[&str]); 11] = [
    ("/api/keys", &["GET", "POST"]),
    ("/api/keys/{key_id}", &["DELETE"]),
    ("/api/approvals", &["GET"]),
    ("/api/approvals/{request_id}/approve", &["POST"]),
    ("/api/approvals/{request_id}/reject", &["POST"]),
    ("/api/sessions/{session_id}/webhooks", &["GET", "POST"]),
    (
        "/api/sessions/{session_id}/webhooks/{webhook_id}",
        &["DELETE"],
    ),
    ("/api/sessions/{session_id}/viewers/revoke", &["POST"]),
    ("/api/sessions/{session_id}/recording", &["GET"]),
    ("/api/sessions/{session_id}/recording/entries", &["GET"]),
    ("/api/sessions/{session_id}/recording/download", &["GET"]),
];

fn with_keys() -> UtermServerConfig {
    let mut config = config();
    config.auth.api_keys_enabled = true;
    config
}

fn filled(path: &str) -> String {
    path.replace("{session_id}", "demo")
        .replace("{webhook_id}", "w1")
        .replace("{request_id}", "r1")
        .replace("{key_id}", "k1")
}

#[tokio::test]
async fn every_route_of_the_reference_is_there_and_authenticated() {
    let server = TestServer::start(with_keys()).await;
    server.add_session("demo", Some("oper1"), "private");
    let mut count = 0;
    for (path, methods) in ROUTES {
        let path = filled(path);
        for method in methods {
            // A path or method nobody registered answers 404 or 405 instead.
            let reply = server.send(method, &path, "", None).await;
            assert_eq!(reply.status, 401, "{method} {path}");
            count += 1;
        }
        let reply = server
            .send("PATCH", &path, &server.tokens.admin, None)
            .await;
        assert_eq!(reply.status, 405, "{path}");
        assert_eq!(reply.header("allow"), Some(methods.join(", ").as_str()));
    }
    assert_eq!(count, 13);
    server.stop().await;
}

/// The status each role gets. `oper1` owns the session and `oper2` does not.
#[tokio::test]
async fn who_may_use_what() {
    let server = TestServer::start(with_keys()).await;
    server.add_session("demo", Some("oper1"), "public");
    let stranger = token("oper2", "operator", json!({}));
    let tokens = &server.tokens;
    let callers = [&tokens.viewer, &tokens.operator, &stranger, &tokens.admin];
    // In the order viewer, owner, another operator, admin. A caller who is let
    // in meets what is behind the check: nothing there (404), a body that is
    // wanted (422), no webhook manager (503).
    let cases: [(&str, &str, Value, [u16; 4]); 13] = [
        ("GET", "/api/keys", Value::Null, [403, 403, 403, 200]),
        ("POST", "/api/keys", json!({}), [403, 403, 403, 422]),
        ("DELETE", "/api/keys/k1", Value::Null, [403, 403, 403, 404]),
        ("GET", "/api/approvals", Value::Null, [403, 403, 403, 200]),
        (
            "POST",
            "/api/approvals/r1/approve",
            Value::Null,
            [403, 403, 403, 404],
        ),
        (
            "POST",
            "/api/approvals/r1/reject",
            Value::Null,
            [403, 403, 403, 404],
        ),
        (
            "GET",
            "/api/sessions/demo/webhooks",
            Value::Null,
            [403, 503, 403, 503],
        ),
        (
            "POST",
            "/api/sessions/demo/webhooks",
            json!({"url": "http://x"}),
            [403, 503, 403, 503],
        ),
        (
            "DELETE",
            "/api/sessions/demo/webhooks/w1",
            Value::Null,
            [403, 503, 403, 503],
        ),
        (
            "POST",
            "/api/sessions/demo/viewers/revoke",
            Value::Null,
            [403, 200, 403, 200],
        ),
        (
            "GET",
            "/api/sessions/demo/recording",
            Value::Null,
            [200, 200, 200, 200],
        ),
        (
            "GET",
            "/api/sessions/demo/recording/entries",
            Value::Null,
            [200, 200, 200, 200],
        ),
        (
            "GET",
            "/api/sessions/demo/recording/download",
            Value::Null,
            [404, 404, 404, 404],
        ),
    ];
    for (method, path, body, expected) in cases {
        let body = (!body.is_null()).then_some(&body);
        for (token, expected) in callers.iter().zip(expected) {
            let reply = server.send(method, path, token, body).await;
            assert_eq!(reply.status, expected, "{method} {path}: {}", reply.body);
        }
    }
    let unknown = server
        .get("/api/sessions/nope/webhooks", &tokens.admin)
        .await;
    assert_eq!(unknown.json(), json!({"detail": "unknown session: nope"}));
    let malformed = server
        .get("/api/sessions/a%20b/webhooks", &tokens.admin)
        .await;
    assert_eq!(
        malformed.json(),
        json!({"detail": "invalid route path parameters"})
    );
    // The two ways the reference spells it.
    let keys = server.get("/api/keys", &tokens.viewer).await;
    assert_eq!(keys.json(), json!({"detail": "admin role required"}));
    let approvals = server.get("/api/approvals", &tokens.viewer).await;
    assert_eq!(approvals.json(), json!({"detail": "Admin role required"}));
    server.stop().await;
}

async fn create(server: &TestServer, token: &str, body: Value) -> Reply {
    server.send("POST", "/api/keys", token, Some(&body)).await
}

fn key(name: &str) -> Value {
    json!({"name": name, "scopes": ["viewer"]})
}

/// Go `TestAPIKeyRoutes`.
#[tokio::test]
async fn a_key_is_shown_once_and_stops_working_when_withdrawn() {
    let jwt = TestServer::start(with_keys()).await;

    let tenant = token("root", "admin", json!({"tenant_id": "acme"}));
    let made = create(
        &jwt,
        &tenant,
        json!({"name": " ci ", "scopes": ["operator", "viewer", "viewer"], "expires_in_s": 60}),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let made = made.json();
    let fields: Vec<&String> = made.as_object().unwrap().keys().collect();
    assert_eq!(
        fields,
        [
            "key",
            "key_id",
            "name",
            "tenant_id",
            "scopes",
            "created_at",
            "expires_at"
        ]
    );
    assert_eq!(made["name"], "ci");
    assert_eq!(made["scopes"], json!(["operator", "viewer"]));
    assert_eq!(made["tenant_id"], "acme");
    let life = made["expires_at"].as_f64().unwrap() - made["created_at"].as_f64().unwrap();
    assert!((life - 60.0).abs() < 1e-3);

    let raw = made["key"].as_str().unwrap();
    let headers = [("X-API-Key", raw)];
    let used = jwt.raw("GET", "/api/approvals", &headers, "").await;
    assert_eq!(used.status, 403, "known, and no admin: {}", used.body);

    let listed = jwt.get("/api/keys", &tenant).await;
    assert!(!listed.body.contains(raw));
    let listed = listed.json();
    let fields: Vec<&String> = listed[0].as_object().unwrap().keys().collect();
    assert_eq!(
        fields,
        [
            "key_id",
            "name",
            "tenant_id",
            "scopes",
            "created_at",
            "expires_at",
            "last_used_at",
            "revoked"
        ]
    );
    assert!(listed[0]["last_used_at"].is_f64());
    assert_eq!(listed[0]["revoked"], false);

    let path = format!("/api/keys/{}", made["key_id"].as_str().unwrap());
    let gone = jwt.send("DELETE", &path, &tenant, None).await;
    assert_eq!(gone.json(), json!({"ok": true, "key_id": made["key_id"]}));
    let used = jwt.raw("GET", "/api/approvals", &headers, "").await;
    assert_eq!(used.status, 401, "from the next request on");

    let unknown = jwt
        .send("DELETE", "/api/keys/no%20such", &tenant, None)
        .await;
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.json(), json!({"detail": "unknown key: no such"}));
    jwt.stop().await;
}

/// Messages of `routes/api_keys.py`, in the order it checks.
#[tokio::test]
async fn what_a_new_key_needs() {
    let server = TestServer::start(with_keys()).await;
    let admin = &token("root", "admin", json!({"tenant_id": "acme"}));
    for (body, detail) in [
        (json!({}), "name is required"),
        (json!({"name": " "}), "name is required"),
        (json!({"name": "k"}), "scopes is required"),
        (
            json!({"name": "k", "scopes": "admin"}),
            "scopes must be a list of role scopes",
        ),
        (
            json!({"name": "k", "scopes": []}),
            "scopes must include at least one role scope",
        ),
        (
            json!({"name": "k", "scopes": [" "]}),
            "invalid role scopes:   (allowed: admin, operator, viewer)",
        ),
        (
            json!({"name": "k", "scopes": ["z", "admin", 1, "z"]}),
            "invalid role scopes: 1, z (allowed: admin, operator, viewer)",
        ),
        (
            json!({"name": "k", "scopes": ["admin"], "tenant_id": null, "expires_in_s": 1}),
            "tenant_id is server-assigned and cannot be supplied",
        ),
        (
            json!({"name": "k", "scopes": ["admin"], "expires_in_s": 0}),
            "expires_in_s must be >= 60",
        ),
        (
            // `int("soon")` makes the reference answer 500, and Go ignores it.
            json!({"name": "k", "scopes": ["admin"], "expires_in_s": "soon"}),
            "expires_in_s must be a whole number",
        ),
    ] {
        let reply = create(&server, admin, body.clone()).await;
        assert_eq!(reply.status, 422, "{body}");
        assert_eq!(reply.json(), json!({"detail": detail}), "{body}");
    }
    // The body's own shape is judged before the caller, as FastAPI does.
    let reply = create(&server, &server.tokens.viewer, json!([])).await;
    assert_eq!(reply.status, 422);
    assert_eq!(reply.json()["detail"][0]["type"], "dict_type");
    let lasting = create(&server, admin, key("lasting")).await;
    assert_eq!(lasting.json()["expires_at"], Value::Null);
    server.stop().await;
}

/// Go `TestAPIKeyTenantIsolation`.
#[tokio::test]
async fn an_admin_of_a_tenant_has_only_its_keys() {
    let server = TestServer::start(with_keys()).await;
    let admin_of = |tenant: &str| token(tenant, "admin", json!({"tenant_id": tenant}));
    let (acme, beta) = (admin_of("acme"), admin_of("beta"));
    let mine = create(&server, &acme, key("a")).await.json();
    let theirs = create(&server, &beta, key("b")).await.json();

    let names = |reply: Reply| -> Vec<String> {
        let keys = reply.json();
        let keys = keys.as_array().unwrap().iter();
        keys.map(|key| key["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(server.get("/api/keys", &acme).await), ["a"]);
    let path = format!("/api/keys/{}", mine["key_id"].as_str().unwrap());
    assert_eq!(server.send("DELETE", &path, &beta, None).await.status, 404);
    assert_eq!(server.send("DELETE", &path, &acme, None).await.status, 200);
    assert_eq!(names(server.get("/api/keys", &acme).await).len(), 0);
    let all = server.get("/api/keys", &server.tokens.admin).await;
    assert_eq!(names(all), ["a", "b"]);
    // One without a tenant makes none, and still withdraws every key.
    let path = format!("/api/keys/{}", theirs["key_id"].as_str().unwrap());
    let gone = server.send("DELETE", &path, &server.tokens.admin, None);
    assert_eq!(gone.await.status, 200);
    server.stop().await;
}

/// A key without a tenant would log in nowhere.
#[tokio::test]
async fn a_key_belongs_to_its_makers_tenant() {
    let server = TestServer::start(with_keys()).await;
    let golden = golden("serverlogins");
    let rows = golden["api_key"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    for row in rows {
        let claims = match &row["tenant"] {
            Value::Null => json!({}),
            tenant => json!({"tenant_id": tenant}),
        };
        let admin = token("alice", "admin", claims);
        let reply = create(&server, &admin, row["body"].clone()).await;
        assert_eq!(reply.status, row["status"], "{row}: {}", reply.body);
        let told = reply.json();
        for field in ["detail", "tenant_id"] {
            let said = told.get(field).unwrap_or(&Value::Null);
            assert_eq!(said, &row[field], "{row}");
        }
        if let Some(key) = told["key"].as_str() {
            let headers = [("X-API-Key", key)];
            let used = server.raw("GET", "/api/sessions", &headers, "").await;
            assert_eq!(used.status, row["logs_in"], "{row}");
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn keys_can_be_off() {
    let server = TestServer::start(config()).await;
    let disabled = json!({"detail": "API key management is disabled"});
    for (method, path, body) in [
        ("GET", "/api/keys", None),
        ("POST", "/api/keys", Some(json!({}))),
        ("DELETE", "/api/keys/k1", None),
    ] {
        let admin = &server.tokens.admin;
        let reply = server.send(method, path, admin, body.as_ref()).await;
        assert_eq!((reply.status, reply.json()), (403, disabled.clone()));
    }
    server.stop().await;
}
