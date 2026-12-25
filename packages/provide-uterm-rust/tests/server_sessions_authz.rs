// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who may do what: every session and page route against every kind of caller.

#![cfg(test)]

mod server_sessions_support;
mod server_support;

use serde_json::{json, Value};
use server_support::{config, token, TestServer, WAIT};

/// The callers. `alice` owns the sessions.
const CALLERS: [(&str, &str, &str, &str); 12] = [
    ("anonymous", "", "", "{}"),
    ("viewer", "view1", "viewer", "{}"),
    ("operator", "oper1", "operator", "{}"),
    ("admin", "admin1", "admin", "{}"),
    ("viewer owner", "alice", "viewer", "{}"),
    ("operator owner", "alice", "operator", "{}"),
    (
        "admin of it",
        "scoped",
        "admin",
        r#"{"admin_session_scope": "SESSION"}"#,
    ),
    (
        "admin of another",
        "scoped",
        "admin",
        r#"{"admin_session_scope": "elsewhere"}"#,
    ),
    (
        "reading admin",
        "admin2",
        "admin",
        r#"{"scope": "session.read"}"#,
    ),
    ("its share viewer", "share:SESSION:bob", "viewer", "{}"),
    (
        "another's share viewer",
        "share:elsewhere:bob",
        "viewer",
        "{}",
    ),
    (
        "idle operator owner",
        "alice",
        "operator",
        r#"{"scope": "profile.read"}"#,
    ),
];

/// What a route asks of its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Needs {
    /// May watch the session.
    Read,
    /// Owns it, or is its admin, as an operator or better.
    Operate,
    /// The same, as an admin.
    Administer,
}

/// The rules as the reference documents them, not as the server computes them.
fn admitted(caller: &str, visibility: &str, needs: Needs) -> bool {
    let reads = match caller {
        "admin" | "viewer owner" | "operator owner" | "admin of it" | "reading admin"
        | "its share viewer" => true,
        "viewer" | "admin of another" | "another's share viewer" => visibility == "public",
        "operator" => visibility != "private",
        _ => false,
    };
    match needs {
        Needs::Read => reads,
        Needs::Operate => matches!(caller, "admin" | "operator owner" | "admin of it"),
        Needs::Administer => matches!(caller, "admin" | "admin of it"),
    }
}

const ROUTES: [(&str, &str, Needs); 22] = [
    ("GET", "/api/sessions/{}", Needs::Read),
    ("GET", "/api/sessions/{}/snapshot", Needs::Read),
    ("GET", "/api/sessions/{}/events", Needs::Read),
    ("GET", "/api/sessions/{}/events/watch", Needs::Read),
    ("GET", "/api/sessions/{}/events/stream", Needs::Read),
    ("POST", "/api/sessions/{}/analyze", Needs::Read),
    ("GET", "/app/session/{}", Needs::Read),
    ("GET", "/app/operator/{}", Needs::Read),
    ("GET", "/app/replay/{}", Needs::Read),
    ("GET", "/app/inspect/{}", Needs::Read),
    ("PATCH", "/api/sessions/{}", Needs::Operate),
    ("POST", "/api/sessions/{}/annotate", Needs::Operate),
    ("POST", "/api/sessions/{}/connect", Needs::Operate),
    ("POST", "/api/sessions/{}/restart", Needs::Operate),
    ("POST", "/api/sessions/{}/clear", Needs::Operate),
    ("POST", "/api/sessions/{}/mode", Needs::Operate),
    ("POST", "/api/sessions/{}/disconnect", Needs::Operate),
    ("DELETE", "/api/sessions/{}", Needs::Administer),
    // Unknown sessions are unknown to every caller alike.
    ("GET", "/api/sessions/ghost", Needs::Read),
    ("GET", "/app/session/ghost", Needs::Read),
    ("POST", "/api/sessions/ghost/connect", Needs::Operate),
    ("DELETE", "/api/sessions/ghost", Needs::Administer),
];

fn body(path: &str) -> Value {
    match path.rsplit('/').next() {
        Some("annotate") => json!({"label": "x"}),
        Some("mode") => json!({"input_mode": "open"}),
        _ => json!({}),
    }
}

#[tokio::test]
async fn every_session_route_admits_whom_it_should() {
    let server = TestServer::start(config()).await;
    let mut judged = 0;
    for visibility in ["public", "operator", "private"] {
        let id = format!("s-{visibility}");
        for (caller, subject, role, claims) in CALLERS {
            let token = if subject.is_empty() {
                String::new()
            } else {
                let claims = serde_json::from_str(&claims.replace("SESSION", &id)).unwrap();
                token(&subject.replace("SESSION", &id), role, claims)
            };
            for (method, path, needs) in ROUTES {
                server.add_session(&id, Some("alice"), visibility);
                let target = path.replace("{}", &id);
                let what = format!("{method} {target} as {caller}");
                if path.ends_with("/stream") && admitted(caller, visibility, needs) {
                    // It would not end by itself.
                    let opened = open(&server, &target, &token).await;
                    assert!(opened, "{what}");
                    judged += 1;
                    continue;
                }
                let body = (method != "GET").then(|| body(path));
                let reply = server.send(method, &target, &token, body.as_ref()).await;
                let expected = if caller == "anonymous" {
                    401
                } else if path.contains("ghost") {
                    404
                } else if admitted(caller, visibility, needs) {
                    200
                } else {
                    403
                };
                assert_eq!(reply.status, expected, "{what}: {}", reply.body);
                judged += 1;
            }
        }
    }
    assert_eq!(judged, 3 * CALLERS.len() * ROUTES.len());
    server.stop().await;
}

async fn open(server: &TestServer, path: &str, token: &str) -> bool {
    let opened = server_sessions_support::EventStream::open(&server.server, path, token);
    tokio::time::timeout(WAIT, opened).await.unwrap().is_ok()
}

/// A refused change changes nothing: it never gets as far as the registry.
#[tokio::test]
async fn a_refusal_reaches_nothing() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", Some("alice"), "private");
    for (method, path, needs) in ROUTES {
        if needs == Needs::Read {
            continue;
        }
        let path = path.replace("{}", "s1");
        for token in ["", &server.tokens.viewer, &server.tokens.operator] {
            let reply = server.send(method, &path, token, Some(&body(&path))).await;
            assert!(matches!(reply.status, 401 | 403 | 404), "{method} {path}");
        }
    }
    assert_eq!(server.registry.calls(), Vec::<String>::new());
    server.stop().await;
}

/// A viewer whose link was revoked reads nothing more.
#[tokio::test]
async fn a_revoked_share_viewer_is_refused_everywhere() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let shared = token("share:s1:bob", "viewer", json!({}));
    assert_eq!(server.get("/api/sessions/s1", &shared).await.status, 200);
    let state = server.server.state();
    let now = state.clock.wall() + 1.0;
    state.authz.revoke_share_viewers("s1", now, None).unwrap();
    for (method, path, needs) in ROUTES {
        if needs == Needs::Read && !path.contains("ghost") {
            let path = path.replace("{}", "s1");
            let reply = server.send(method, &path, &shared, None).await;
            assert_eq!(reply.status, 403, "{path}");
        }
    }
    let reply = server.get("/api/sessions", &shared).await;
    assert_eq!(reply.json(), json!([]));
    server.stop().await;
}
