// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Quick connect, tunnels and their shares over HTTP. Ports
//! `routes_tunnels_full_test.go` and `tunnel_share_auth_test.go`.

#![cfg(test)]

mod server_support;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use provide_uterm::hub::ManualClock;
use provide_uterm::server::{MemoryRegistry, RegistryError, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{CookieSameSite, UtermServerConfig};
use provide_uterm::tunnel::verify_token;
use serde_json::{json, Value};
use server_support::{config, golden, object, token, Reply, TestServer, WORKER_TOKEN};

/// The routes the reference serves in the areas of `routes_tunnels` and
/// `routes_platform`, as the running application lists them. From the root of
/// the repository, with every `packages/*/src` on `PYTHONPATH` and a home of its
/// own, for the application writes `~/.cache/uterm/dev_token`:
///
/// ```text
/// HOME=$(mktemp -d) uv run --no-sync python -c '
/// import provide.uterm.server.app as a, provide.uterm.server.app.factory_impl as f
/// a._validate_frontend_assets = lambda: None
/// f.mount_frontend_assets = lambda *x, **k: None
/// from provide.uterm.server.config import default_server_config
/// def walk(rs, pre=""):
///     for r in rs:
///         if hasattr(r, "path") and hasattr(r, "endpoint"):
///             print(sorted(getattr(r, "methods", None) or ["WS"]), pre + r.path)
///         elif hasattr(r, "original_router"):
///             walk(r.original_router.routes, pre + (getattr(r, "prefix", "") or ""))
/// walk(a.create_server_app(default_server_config()).routes)'
/// ```
const REFERENCE: [(&str, &str); 13] = [
    ("POST", "/api/connect"),
    ("POST", "/api/tunnels"),
    ("DELETE", "/api/tunnels/{tunnel_id}/tokens"),
    ("POST", "/api/tunnels/{tunnel_id}/tokens/rotate"),
    ("GET", "/s/{session_id}"),
    ("WS", "/tunnel/{worker_id}"),
    ("GET", "/api/graphical-targets"),
    ("POST", "/api/graphical-targets"),
    ("GET", "/api/graphical-targets/{target_id}"),
    ("PUT", "/api/graphical-targets/{target_id}"),
    ("DELETE", "/api/graphical-targets/{target_id}"),
    ("POST", "/api/pam-events"),
    ("WS", "/worker/{worker_id}/hijack/{hijack_id}/gui/vnc"),
];

#[tokio::test]
async fn every_route_of_the_reference_is_served() {
    let server = TestServer::start(config()).await;
    for (method, path) in REFERENCE {
        let path = path.replace("{hijack_id}", "abc").replace('{', "");
        let path = path.replace('}', "");
        if method == "WS" {
            // Nobody may connect; a path that is not there would be a 404.
            let refused = server.websocket(&path, "").await.unwrap_err();
            assert_eq!(refused.0, 401, "{path}");
            continue;
        }
        let reply = server.send(method, &path, "", None).await;
        let expected = if path.starts_with("/s/") { 302 } else { 401 };
        assert_eq!(reply.status, expected, "{method} {path}: {}", reply.body);
    }
    // Go lists tunnels; the reference does not.
    let reply = server.get("/api/tunnels", &server.tokens.admin).await;
    assert_eq!(reply.status, 405);

    // The capabilities every port shares.
    let served: Vec<(String, String)> = golden("apiroutes")["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|route| {
            let text = |key: &str| route[key].as_str().unwrap().to_owned();
            (text("method"), text("template"))
        })
        .filter(|(_, path)| path.starts_with("/api/tunnels") || path == "/api/pam-events")
        .collect();
    assert_eq!(served.len(), 4);
    for (method, path) in &served {
        assert!(REFERENCE.contains(&(method, path)), "{method} {path}");
    }
}

fn invite(url: &Value) -> String {
    url.as_str()
        .unwrap()
        .split_once("?invite=")
        .unwrap()
        .1
        .to_owned()
}

/// A tunnel of `oper1`'s, as its creator is told of it.
async fn tunnel(server: &TestServer, body: Value) -> Value {
    let reply = server.send("POST", "/api/tunnels", &server.tokens.operator, Some(&body));
    let reply = reply.await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.json()
}

fn id_of(tunnel: &Value) -> String {
    tunnel["tunnel_id"].as_str().unwrap().to_owned()
}

/// Uses an invite and returns the cookie it gave, as a request sends it.
async fn redeem(server: &TestServer, id: &str, invite: &str) -> String {
    let reply = server.get(&format!("/s/{id}?invite={invite}"), "").await;
    assert_eq!(reply.status, 302, "{}", reply.body);
    let cookie = reply.header("set-cookie").unwrap();
    cookie.split_once(';').unwrap().0.to_owned()
}

async fn with_cookie(server: &TestServer, method: &str, path: &str, cookie: &str) -> Reply {
    server.raw(method, path, &[("Cookie", cookie)], "").await
}

#[tokio::test]
async fn a_tunnel_is_a_private_session_with_three_tokens() {
    let server = TestServer::start(config()).await;
    let body = json!({"tunnel_type": " http ", "display_name": "", "ttl_s": 5});
    let made = tunnel(&server, body).await;
    let keys: Vec<&String> = made.as_object().unwrap().keys().collect();
    let expected = [
        "tunnel_id",
        "display_name",
        "tunnel_type",
        "ws_endpoint",
        "worker_token",
        "share_url",
        "control_url",
        "expires_at",
    ];
    assert_eq!(keys, expected);
    let id = id_of(&made);
    let random = id.strip_prefix("tunnel-").unwrap();
    assert!(random.len() == 12 && random.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(made["tunnel_type"], "http");
    assert_eq!(made["display_name"], "tunnel");

    let state = server.server.state();
    let definition = state.registry.definition(&id).await.unwrap();
    assert_eq!(definition.owner.as_deref(), Some("oper1"));
    assert_eq!(definition.visibility.as_str(), "private");
    assert_eq!(definition.connector_type, "websocket");
    let record = state.tunnels.get_token(&id).unwrap();
    // Five seconds were asked for, and a minute is the least.
    assert!((record.expires_at - record.created_at - 60.0).abs() < 1e-6);
    assert_eq!(record.share_page, "inspect");
    assert_eq!(record.issued_ip, None);
    let worker_token = made["worker_token"].as_str().unwrap();
    assert!(verify_token(worker_token, &record.worker_token_hash));
}

#[tokio::test]
async fn lifetimes_are_clamped_and_must_be_numbers() {
    let server = TestServer::start(config()).await;
    let default = config().tunnel.token_ttl_s;
    for (asked, lives) in [
        (json!({}), default),
        (json!({"ttl_s": null}), default),
        (json!({"ttl_s": 120}), 120),
        (json!({"ttl_s": "121"}), 121),
        (json!({"ttl_s": 122.9}), 122),
        (json!({"ttl_s": -1}), 60),
        (json!({"ttl_s": i64::MAX}), default * 24),
        (json!({"ttl_s": 1e300}), default * 24),
    ] {
        let id = id_of(&tunnel(&server, asked.clone()).await);
        let record = server.server.state().tunnels.get_token(&id).unwrap();
        #[allow(clippy::cast_precision_loss)]
        let lives = lives as f64;
        assert!(
            (record.expires_at - record.created_at - lives).abs() < 1e-3,
            "{asked}"
        );
    }
    let sessions = server.registry.calls().len();
    for asked in [json!("soon"), json!([]), json!(true), json!("1.5")] {
        let body = json!({"ttl_s": asked});
        let reply = server
            .send("POST", "/api/tunnels", &server.tokens.admin, Some(&body))
            .await;
        assert_eq!(reply.status, 422, "{asked}");
    }
    assert_eq!(server.registry.calls().len(), sessions);
}

#[tokio::test]
async fn urls_use_the_public_address_or_the_one_asked() {
    let mut public = config();
    public.server.public_base_url = "https://uterm.example/".to_owned();
    let server = TestServer::start(public).await;
    let made = tunnel(&server, json!({})).await;
    let id = id_of(&made);
    assert_eq!(
        made["ws_endpoint"],
        format!("wss://uterm.example/tunnel/{id}")
    );
    let share = made["share_url"].as_str().unwrap();
    assert!(share.starts_with(&format!("https://uterm.example/s/{id}?invite=")));

    let mut blank = config();
    blank.server.public_base_url = String::new();
    let server = TestServer::start(blank).await;
    let made = tunnel(&server, json!({})).await;
    let id = id_of(&made);
    assert_eq!(
        made["ws_endpoint"],
        format!("ws://{}/tunnel/{id}", server.address)
    );
}

#[tokio::test]
async fn registry_failures_leave_no_tokens() {
    let server = TestServer::start(config()).await;
    for (error, status) in [
        (RegistryError::Conflict("full".to_owned()), 409),
        (RegistryError::Invalid("bad".to_owned()), 422),
        (RegistryError::Internal("disk path".to_owned()), 500),
    ] {
        for path in ["/api/tunnels", "/api/connect"] {
            server.registry.fail_next(error.clone());
            let body = json!({"connector_type": "shell"});
            let reply = server
                .send("POST", path, &server.tokens.admin, Some(&body))
                .await;
            assert_eq!(reply.status, status, "{path}");
            assert!(!reply.body.contains("disk path"));
        }
    }
    assert!(server.server.state().tunnels.list_tokens().is_empty());
}

#[tokio::test]
async fn revoking_and_rotating_is_for_the_owner() {
    let server = probing(config()).await;
    let made = tunnel(&server, json!({"tunnel_type": "http"})).await;
    let id = id_of(&made);
    let (revoke, rotate) = (
        format!("/api/tunnels/{id}/tokens"),
        format!("/api/tunnels/{id}/tokens/rotate"),
    );
    let stranger = token("oper2", "operator", json!({}));
    for caller in [&stranger, &server.tokens.viewer] {
        assert_eq!(
            server.send("DELETE", &revoke, caller, None).await.status,
            403
        );
        assert_eq!(server.send("POST", &rotate, caller, None).await.status, 403);
    }
    let missing = server
        .send("POST", "/api/tunnels/nope/tokens/rotate", &stranger, None)
        .await;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["detail"], "unknown session: nope");

    let old_cookie = redeem(&server, &id, &invite(&made["share_url"])).await;
    let rotated = server
        .send("POST", &rotate, &server.tokens.operator, None)
        .await;
    assert_eq!(rotated.status, 200);
    let rotated = rotated.json();
    assert_eq!(rotated["tunnel_id"], id.as_str());
    assert_ne!(rotated["worker_token"], made["worker_token"]);
    let session = format!("/api/sessions/{id}/probe");
    // Neither the old cookie nor the unused old invite is good any more.
    assert_eq!(
        with_cookie(&server, "GET", &session, &old_cookie)
            .await
            .status,
        401
    );
    let old = invite(&made["control_url"]);
    let reply = server.get(&format!("/s/{id}?invite={old}"), "").await;
    assert_eq!(reply.status, 403);
    let new = server
        .get(
            &format!("/s/{id}?invite={}", invite(&rotated["share_url"])),
            "",
        )
        .await;
    // It is still an HTTP tunnel.
    let page = format!("/app/inspect/{id}");
    assert_eq!(new.header("location"), Some(page.as_str()));

    // Revoking twice is as good as once.
    for _ in 0..2 {
        let reply = server
            .send("DELETE", &revoke, &server.tokens.admin, None)
            .await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.json(), json!({"ok": true, "session_id": id}));
    }
    let gone = invite(&rotated["control_url"]);
    let reply = server.get(&format!("/s/{id}?invite={gone}"), "").await;
    assert_eq!(reply.status, 403);
    let reply = server
        .send("POST", &rotate, &server.tokens.admin, None)
        .await;
    assert_eq!(reply.status, 404);
    assert_eq!(reply.json()["detail"], format!("no tunnel tokens for {id}"));
}

#[tokio::test]
async fn an_invite_is_good_once_and_for_its_own_session() {
    let mut secure = config();
    secure.tunnel.cookie_secure = true;
    secure.tunnel.cookie_samesite = CookieSameSite::Strict;
    let server = TestServer::start(secure).await;
    let made = tunnel(&server, json!({})).await;
    let other = id_of(&tunnel(&server, json!({})).await);
    let id = id_of(&made);
    let share = invite(&made["share_url"]);
    let reply = server.get(&format!("/s/{id}?invite={share}"), "").await;
    assert_eq!(reply.status, 302);
    let page = format!("/app/session/{id}");
    assert_eq!(reply.header("location"), Some(page.as_str()));
    let cookie = reply.header("set-cookie").unwrap();
    let (value, attributes) = cookie.split_once("; ").unwrap();
    assert_eq!(attributes, "HttpOnly; Path=/; SameSite=strict; Secure");
    let value = value.strip_prefix(&format!("uterm_tunnel_{id}=")).unwrap();
    let record = server.server.state().tunnels.get_token(&id).unwrap();
    assert!(verify_token(value, &record.share_token_hash));

    for (session, invite) in [
        (&id, share.as_str()),
        (&id, "nonsense"),
        // Spent by trying it elsewhere.
        (&other, &invite(&made["control_url"])),
        (&id, &invite(&made["control_url"])),
    ] {
        let reply = server
            .get(&format!("/s/{session}?invite={invite}"), "")
            .await;
        assert_eq!(reply.status, 403);
        assert_eq!(reply.json()["detail"], "invalid or expired invite");
        assert_eq!(reply.header("set-cookie"), None);
    }

    // Without one there is a page to go to and nothing to go with.
    for session in [id.as_str(), "unknown"] {
        let reply = server.get(&format!("/s/{session}"), "").await;
        assert_eq!(reply.status, 302);
        assert_eq!(reply.header("set-cookie"), None);
    }
    for bad in ["/s/a%2Fb", "/s/..%2f..", "/s/%0d%0aX:%20y"] {
        assert_eq!(server.get(bad, "").await.status, 422, "{bad}");
    }
}

#[tokio::test]
async fn an_invite_for_tokens_since_replaced_is_stale() {
    let server = TestServer::start(config()).await;
    let made = tunnel(&server, json!({})).await;
    let id = id_of(&made);
    let tunnels = &server.server.state().tunnels;
    let mut record = tunnels.get_token(&id).unwrap();
    record.share_token_hash = provide_uterm::tunnel::hash_token("another");
    tunnels.put_token(&id, record);
    let share = invite(&made["share_url"]);
    let reply = server.get(&format!("/s/{id}?invite={share}"), "").await;
    assert_eq!(reply.status, 403);
    assert_eq!(reply.json()["detail"], "stale invite");
}

/// A server on a clock that stands still.
async fn frozen(mut config: UtermServerConfig) -> (TestServer, Arc<ManualClock>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let clock = Arc::new(ManualClock::new(now.as_secs_f64()));
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, Arc::<ManualClock>::clone(&clock), |_| {}).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    let sessions = Arc::<MemoryRegistry>::clone(&registry);
    let server = ServerBuilder::new(config, core, sessions)
        .routes(probe::routes)
        .test_mode(false);
    (TestServer::run(server.build(), registry).await, clock)
}

#[tokio::test]
async fn invites_and_cookies_expire() {
    let (server, clock) = frozen(config()).await;
    let start = server.server.state().clock.wall();
    let made = tunnel(&server, json!({"ttl_s": 60})).await;
    let id = id_of(&made);
    let cookie = redeem(&server, &id, &invite(&made["share_url"])).await;
    let path = format!("/api/sessions/{id}/probe");
    clock.set_wall(start + 60.0);
    let live = with_cookie(&server, "GET", &path, &cookie).await;
    assert_eq!(live.status, 200);
    clock.set_wall(start + 60.1);
    let reply = with_cookie(&server, "GET", &path, &cookie).await;
    assert_eq!(reply.status, 401);
    let control = invite(&made["control_url"]);
    let reply = server.get(&format!("/s/{id}?invite={control}"), "").await;
    assert_eq!(reply.status, 403);
}

#[tokio::test]
async fn bound_tokens_only_work_from_where_they_were_issued() {
    let mut bound = config();
    bound.tunnel.ip_binding = true;
    let server = probing(bound).await;
    let made = tunnel(&server, json!({})).await;
    let id = id_of(&made);
    let tunnels = &server.server.state().tunnels;
    let mut record = tunnels.get_token(&id).unwrap();
    assert_eq!(record.issued_ip.as_deref(), Some("127.0.0.1"));
    let cookie = redeem(&server, &id, &invite(&made["share_url"])).await;
    let path = format!("/api/sessions/{id}/probe");
    assert_eq!(
        with_cookie(&server, "GET", &path, &cookie).await.status,
        200
    );
    record.issued_ip = Some("192.0.2.1".to_owned());
    tunnels.put_token(&id, record);
    assert_eq!(
        with_cookie(&server, "GET", &path, &cookie).await.status,
        401
    );
    let worker = made["worker_token"].as_str().unwrap();
    let refused = server.websocket(&format!("/tunnel/{id}"), worker).await;
    assert_eq!(refused.unwrap_err().0, 401);
}

/// A server with the routes of [`probe`].
async fn probing(config: UtermServerConfig) -> TestServer {
    TestServer::start_with(config, |builder| builder.routes(probe::routes)).await
}

/// Who a cookie makes the caller on a path, by what the probe there says.
mod probe {
    use axum::routing::get;
    use provide_uterm::server::{AppState, AuthPrincipal, RouteGroup};

    pub(crate) fn routes(state: &AppState) -> RouteGroup {
        let mut group = RouteGroup::new(state);
        for path in PATHS {
            group = group.route(&path.replace("ID", "{probe_id}"), get(who));
        }
        group
    }

    pub(crate) const PATHS: [&str; 6] = [
        "/api/sessions/ID/probe",
        "/app/session/ID/probe",
        "/app/connect/ID",
        "/ws/browser/ID/probe",
        "/api/previous-sessions/ID/probe",
        "/ui/ID/probe",
    ];

    async fn who(principal: AuthPrincipal) -> String {
        let principal = &*principal;
        let link = principal.link.as_ref().unwrap();
        format!(
            "{} {:?} {}: {:?} {:?} {:?} {}",
            principal.subject_id,
            principal.roles,
            link.subject_id,
            link.roles,
            link.scopes,
            link.admin_session_scope,
            link.tunnel_share
        )
    }
}

#[tokio::test]
async fn a_share_cookie_opens_its_own_session_only() {
    let server = probing(config()).await;
    let made = tunnel(&server, json!({})).await;
    let other = id_of(&tunnel(&server, json!({})).await);
    let id = id_of(&made);
    let viewer = redeem(&server, &id, &invite(&made["share_url"])).await;
    let operator = redeem(&server, &id, &invite(&made["control_url"])).await;
    let path = format!("/api/sessions/{id}/probe");
    let reply = with_cookie(&server, "GET", &path, &viewer).await;
    let link = format!("share:{id}:viewer");
    let expected = format!("{link} {{}} {link}: {{Viewer}} {{\"session.read\"}} None true");
    assert_eq!(reply.body, expected);
    let reply = with_cookie(&server, "GET", &path, &operator).await;
    let link = format!("share:{id}:operator");
    let expected = format!("{link} {{}} {link}: {{Admin}} {{\"*\"}} Some(\"{id}\") false");
    assert_eq!(reply.body, expected);

    let token = viewer.split_once('=').unwrap().1;
    for cookie in [&viewer, &operator] {
        // The other tunnel, with the cookie as it is and under the other name.
        let path = format!("/api/sessions/{other}/probe");
        assert_eq!(with_cookie(&server, "GET", &path, cookie).await.status, 401);
        let value = cookie.split_once('=').unwrap().1;
        let renamed = format!("uterm_tunnel_{other}={value}");
        assert_eq!(
            with_cookie(&server, "GET", &path, &renamed).await.status,
            401
        );
        // And everything that belongs to no session.
        for path in &probe::PATHS[1..] {
            let path = path.replace("ID", &id);
            let reply = with_cookie(&server, "GET", &path, cookie).await;
            assert_eq!(reply.status, 401, "{path}");
        }
        for (method, path) in [
            ("POST", "/api/connect".to_owned()),
            ("POST", "/api/tunnels".to_owned()),
            ("DELETE", format!("/api/tunnels/{id}/tokens")),
            ("POST", format!("/api/tunnels/{id}/tokens/rotate")),
            ("GET", "/api/graphical-targets".to_owned()),
            ("POST", "/api/graphical-targets".to_owned()),
            ("GET", "/api/graphical-targets/x".to_owned()),
            ("PUT", "/api/graphical-targets/x".to_owned()),
            ("DELETE", "/api/graphical-targets/x".to_owned()),
            ("POST", "/api/pam-events".to_owned()),
        ] {
            let reply = with_cookie(&server, method, &path, cookie).await;
            assert_eq!(reply.status, 401, "{method} {path}");
        }
        for path in [
            format!("/tunnel/{id}"),
            format!("/worker/{other}/hijack/abc/gui/vnc"),
        ] {
            let refused = server.websocket_with(&path, &[("cookie", cookie)]).await;
            assert_eq!(refused.unwrap_err().0, 401, "{path}");
        }
    }
    // Only a cookie counts.
    for path in [
        format!("/api/sessions/{id}/probe?token={token}"),
        format!("/api/sessions/{id}/probe?access_token={token}"),
    ] {
        assert_eq!(server.get(&path, "").await.status, 401);
    }
    let path = format!("/api/sessions/{id}/probe");
    assert_eq!(server.get(&path, token).await.status, 401);
}

#[tokio::test]
async fn tokens_become_the_roles_of_the_golden() {
    let golden = golden("sessionauth");
    let server = probing(config()).await;
    let text = |key: &str| golden[key].as_str().unwrap().to_owned();
    let id = text("worker_id");
    server.server.state().tunnels.put_token(
        &id,
        provide_uterm::tunnel::TokenRecord {
            share_token_hash: text("share_hash"),
            control_token_hash: text("control_hash"),
            expires_at: f64::MAX,
            ..Default::default()
        },
    );
    let path = format!("/api/sessions/{id}/probe");
    for case in golden["share_roles"].as_array().unwrap() {
        let token = case["token"].as_str().unwrap();
        let cookie = format!("{}={token}", text("cookie_name"));
        let reply = with_cookie(&server, "GET", &path, &cookie).await;
        let role = match reply.status {
            200 if reply.body.contains("{Admin}") => json!("admin"),
            200 if reply.body.contains("{Viewer}") => json!("viewer"),
            401 => Value::Null,
            _ => panic!("{reply:?}"),
        };
        assert_eq!(role, case["role"], "{}", case["name"]);
    }
}

#[tokio::test]
async fn quick_connect_starts_a_private_session_and_keeps_its_password_from_answers() {
    let server = TestServer::start(config()).await;
    let body = json!({
        "connector_type": " ssh ", "display_name": "  ", "host": "127.0.0.1",
        "username": "ada", "password": "hunter2-hunter2", "passphrase": "x", "secret": "y", // pragma: allowlist secret
        "token": "z", "tags": [" a ", "", 7], "owner": "admin1", "visibility": "public",
        "ephemeral": false, "recording_enabled": 1,
    });
    let reply = server
        .send("POST", "/api/connect", &server.tokens.operator, Some(&body))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(!reply.body.contains("hunter2"));
    let answer = reply.json();
    let id = answer["session_id"].as_str().unwrap();
    assert!(id.starts_with("connect-") && id.len() == 20);
    assert_eq!(answer["url"], format!("/app/session/{id}"));
    assert_eq!(answer["display_name"], "ssh");
    assert_eq!(answer["tags"], json!(["a", "7"]));
    let state = server.server.state();
    let definition = state.registry.definition(id).await.unwrap();
    // Not what the caller asked for.
    assert_eq!(definition.owner.as_deref(), Some("oper1"));
    assert_eq!(definition.visibility.as_str(), "private");
    assert!(definition.ephemeral);
    assert_eq!(definition.recording_enabled, Some(true));
    let config = &definition.connector_config;
    // It is what the connector signs in with.
    assert_eq!(config.get("password"), Some(&body["password"]));
    assert_eq!(config.get("host"), Some(&json!("127.0.0.1")));
    assert_eq!(config.get("owner"), None);
}

#[tokio::test]
async fn quick_connect_is_held_to_the_egress_rules() {
    let mut strict = config();
    strict.security.block_private_connector_targets = true;
    let server = TestServer::start(strict).await;
    for host in ["169.254.169.254", "10.0.0.1", "127.0.0.1"] {
        let body = json!({"connector_type": "ssh", "host": host, "username": "a"});
        let reply = server
            .send("POST", "/api/connect", &server.tokens.admin, Some(&body))
            .await;
        assert_eq!(reply.status, 422, "{host}");
    }
    assert!(server.registry.calls().is_empty());
}

#[tokio::test]
async fn who_may_do_what() {
    let server = TestServer::start(config()).await;
    let narrowed = token("oper3", "operator", json!({"scope": "session.read"}));
    let create = object(json!({"connector_type": "shell"}));
    let create = Value::Object(create);
    for (caller, connect) in [
        ("", 401),
        ("rubbish", 401),
        (WORKER_TOKEN, 401),
        (server.tokens.viewer.as_str(), 403),
        (narrowed.as_str(), 403),
        (server.tokens.operator.as_str(), 200),
        (server.tokens.admin.as_str(), 200),
    ] {
        for path in ["/api/connect", "/api/tunnels"] {
            let reply = server.send("POST", path, caller, Some(&create)).await;
            assert_eq!(reply.status, connect, "{path} {caller}");
        }
    }
    for (body, status) in [("[]", 422), ("{", 422), ("\"x\"", 422)] {
        for path in ["/api/connect", "/api/tunnels"] {
            let bearer = format!("Bearer {}", server.tokens.admin);
            let headers = [
                ("Authorization", bearer.as_str()),
                ("Content-Type", "application/json"),
            ];
            let reply = server.raw("POST", path, &headers, body).await;
            assert_eq!(reply.status, status, "{path} {body}");
        }
    }
}

#[tokio::test]
async fn token_routes_take_the_ids_of_the_shared_registry() {
    let server = TestServer::start(config()).await;
    let long = "a".repeat(64);
    let longer = "a".repeat(65);
    for (id, revoke, rotate) in [
        (long.as_str(), 200, 404),
        ("A_z-9", 200, 404),
        (longer.as_str(), 422, 422),
        ("%C3%A9", 422, 422),
        ("a.b", 422, 422),
        ("a%0A", 422, 422),
    ] {
        for (method, end, status) in [("DELETE", "", revoke), ("POST", "/rotate", rotate)] {
            let path = format!("/api/tunnels/{id}/tokens{end}");
            let reply = server.send(method, &path, &server.tokens.admin, None).await;
            assert_eq!(reply.status, status, "{method} {id}");
            if status == 422 {
                let detail = json!({"detail": "invalid route path parameters"});
                assert_eq!(reply.json(), detail);
            }
        }
    }
}
