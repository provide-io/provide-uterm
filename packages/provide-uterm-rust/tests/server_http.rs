// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The HTTP surface: access rules, middleware, validation, refusals. Expected
//! answers not taken from a Go test were read off the running Python reference.

#![cfg(test)]

mod server_support;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use provide_uterm::hub::PolicyGateError;
use provide_uterm::server::{
    json_response, AdminPrincipal, ApiError, AppState, AuthPrincipal, BodyShape, HijackPath,
    JsonBody, PathId, QueryParams, RegistryError, RouteGroup, SessionId, WorkerAccess, WorkerId,
    HUB_FAILED, INITIAL_METRICS,
};
use provide_uterm::serverauth::Role;
use provide_uterm::serverconfig::{
    CaptureSocketMode, ConfigValue, ControlPlaneBackend, GatewayConfig, UtermServerConfig,
};
use serde_json::{json, Value};
use server_support::{config, token, Reply, TestServer};

/// Routes that show what the seam does.
fn probes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state)
        .route("/t/who", get(who))
        .route("/t/admin", get(admin))
        .route("/t/role", get(role))
        .route("/t/id/{session_id}", get(path_id).delete(path_id))
        .route("/t/session/{session_id}", get(session_id))
        .route("/t/read/{session_id}", get(read))
        .route("/t/query", get(query))
        .route("/t/dict", post(dict))
        .route("/t/model", post(model))
        .route("/t/panic", get(panics))
        .route("/t/registry/{session_id}", get(registry))
        .public("/t/open", get(open))
        .route("/worker/{worker_id}/unstated", post(worker))
        .worker_route(
            "/worker/{worker_id}/hijack/probe_acquire",
            WorkerAccess::Hijack,
            post(worker),
        )
        .worker_route(
            "/worker/{worker_id}/probe_input_mode",
            WorkerAccess::Mode,
            post(worker),
        )
        .worker_route(
            "/worker/{worker_id}/probe_disconnect_worker",
            WorkerAccess::Admin,
            post(worker),
        )
        .worker_route(
            "/worker/{worker_id}/hijack/{hijack_id}/probe_snapshot",
            WorkerAccess::Read,
            get(lease),
        )
}

fn ok(value: &Value) -> Response {
    json_response(StatusCode::OK, value)
}

async fn who(principal: AuthPrincipal) -> Response {
    ok(&json!(principal.subject_id))
}

async fn admin(principal: AdminPrincipal) -> Response {
    ok(&json!(principal.subject_id))
}

async fn role(principal: AuthPrincipal) -> Result<Response, ApiError> {
    principal.require_any_role(&[Role::Operator, Role::Admin])?;
    Ok(ok(&json!("yes")))
}

async fn path_id(PathId(id): PathId) -> Response {
    ok(&json!(id))
}

async fn session_id(SessionId(id): SessionId) -> Response {
    ok(&json!(id))
}

async fn read(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    PathId(id): PathId,
) -> Result<Response, ApiError> {
    let session = state.readable_session(&principal, &id).await?;
    Ok(ok(&json!(session.display_name)))
}

async fn query(mut query: QueryParams) -> Result<Response, ApiError> {
    let limit = query.int("limit", 200, 1, Some(500));
    let after = query.int("after_seq", 0, 0, None);
    query.check()?;
    Ok(ok(&json!([limit, after])))
}

async fn dict(body: JsonBody) -> Result<Response, ApiError> {
    Ok(ok(&body.object(BodyShape::Dict)?.into()))
}

async fn model(body: JsonBody) -> Result<Response, ApiError> {
    let body = body.optional_object(BodyShape::Model)?;
    Ok(ok(&json!(body)))
}

async fn panics() -> Response {
    panic!("a secret nobody may read")
}

async fn registry(State(state): State<AppState>, PathId(id): PathId) -> Result<Response, ApiError> {
    let status = state.registry.status(&id).await;
    let status = status.map_err(|error| ApiError::from_registry(&id, &error))?;
    provide_uterm::server::json_of(StatusCode::OK, &status)
}

/// Takes a principal on a route that has none.
async fn open(principal: AuthPrincipal) -> Response {
    ok(&json!(principal.subject_id))
}

async fn worker(WorkerId(id): WorkerId) -> Response {
    ok(&json!(id))
}

async fn lease(path: HijackPath) -> Response {
    ok(&json!([path.worker_id, path.hijack_id]))
}

async fn start(config: UtermServerConfig) -> TestServer {
    TestServer::start_with(config, |builder| builder.routes(probes)).await
}

#[track_caller]
fn check(reply: &Reply, status: u16, body: &Value) {
    assert_eq!((reply.status, &reply.json()), (status, body));
    assert_eq!(reply.header("content-type"), Some("application/json"));
}

#[tokio::test]
async fn callers_must_be_somebody() {
    let server = start(config()).await;
    let refused = json!({"detail": "authentication required"});
    check(&server.get("/t/who", "").await, 401, &refused);
    check(&server.get("/t/who", "no.such.token").await, 401, &refused);
    let anonymous = token("anonymous", "admin", json!({}));
    check(&server.get("/t/who", &anonymous).await, 401, &refused);
    assert_eq!(
        server
            .server
            .state()
            .metrics
            .get("auth_failures_http_total"),
        3
    );

    let reply = server.get("/t/who", &server.tokens.viewer).await;
    check(&reply, 200, &json!("view1"));
    // Without a principal its extractor refuses, whatever the caller sent.
    check(
        &server.get("/t/open", &server.tokens.admin).await,
        401,
        &refused,
    );
    server.stop().await;
}

#[tokio::test]
async fn roles() {
    let server = start(config()).await;
    let tokens = &server.tokens;
    check(
        &server.get("/t/admin", &tokens.admin).await,
        200,
        &json!("admin1"),
    );
    let refused = json!({"detail": "admin role required"});
    check(
        &server.get("/t/admin", &tokens.operator).await,
        403,
        &refused,
    );
    check(
        &server.get("/t/role", &tokens.operator).await,
        200,
        &json!("yes"),
    );
    let refused = json!({"detail": "insufficient role privileges"});
    check(&server.get("/t/role", &tokens.viewer).await, 403, &refused);
    server.stop().await;
}

#[tokio::test]
async fn sessions_are_judged_by_their_definition() {
    let server = start(config()).await;
    server.add_session("open", Some("alice"), "public");
    server.add_session("mine", Some("alice"), "private");
    let alice = token("alice", "viewer", json!({}));
    let viewer = &server.tokens.viewer;
    check(
        &server.get("/t/read/mine", &alice).await,
        200,
        &json!("mine"),
    );
    check(
        &server.get("/t/read/open", viewer).await,
        200,
        &json!("open"),
    );
    let refused = json!({"detail": "insufficient privileges"});
    check(&server.get("/t/read/mine", viewer).await, 403, &refused);
    let unknown = json!({"detail": "unknown session: nope"});
    check(&server.get("/t/read/nope", viewer).await, 404, &unknown);
    server.stop().await;
}

#[tokio::test]
async fn tenant_admin_can_manage_only_workers_in_their_tenant() {
    let server = start(config()).await;
    // Both sessions are visible. Only tenant membership differs.
    server.add_session_of("blue", "local", None, "public");
    server.add_session_of("green", "other", None, "public");
    let admin = token("operator", "admin", json!({"tenant_id": "blue"}));
    let manage = |id: &str| format!("/worker/{id}/probe_disconnect_worker");

    let local = server.send("POST", &manage("local"), &admin, None).await;
    check(&local, 200, &json!("local"));
    let other = server.send("POST", &manage("other"), &admin, None).await;
    check(&other, 403, &json!({"detail": "admin role required"}));
    server.stop().await;
}

#[tokio::test]
async fn worker_routes_need_a_right_to_the_session() {
    let server = start(config()).await;
    server.add_session("w1", None, "public");
    let (admin, viewer) = (server.tokens.admin.clone(), server.tokens.viewer.clone());
    let post = |path: &'static str, token: String| {
        let server = &server;
        async move { server.send("POST", path, &token, None).await }
    };
    let refused = json!({"detail": "insufficient privileges"});
    let admins = json!({"detail": "admin role required"});

    check(
        &post("/worker/w1/hijack/probe_acquire", admin.clone()).await,
        200,
        &json!("w1"),
    );
    check(
        &post("/worker/w1/hijack/probe_acquire", viewer.clone()).await,
        403,
        &refused,
    );
    // An encoded id is judged like the plain one: no spelling gets around it.
    check(
        &post("/worker/%771/hijack/probe_acquire", viewer.clone()).await,
        403,
        &refused,
    );
    check(
        &post("/worker/w1/probe_input_mode", viewer.clone()).await,
        403,
        &refused,
    );
    check(
        &post("/worker/w1/probe_disconnect_worker", viewer.clone()).await,
        403,
        &admins,
    );
    check(
        &post("/worker/w1/probe_disconnect_worker", admin.clone()).await,
        200,
        &json!("w1"),
    );
    // A route that states no access is for admins.
    check(
        &post("/worker/w1/unstated", viewer.clone()).await,
        403,
        &admins,
    );
    let anonymous = json!({"detail": "authentication required"});
    check(
        &post("/worker/w1/unstated", String::new()).await,
        401,
        &anonymous,
    );

    let unknown = json!({"detail": "unknown session: x"});
    check(
        &post("/worker/x/hijack/probe_acquire", admin.clone()).await,
        404,
        &unknown,
    );
    let reply = server
        .get("/worker/w1/hijack/0a-f/probe_snapshot", &viewer)
        .await;
    check(&reply, 200, &json!(["w1", "0a-f"]));
    let reply = server.get("/worker/w1/hijack/probe_acquire", &admin).await;
    check(&reply, 405, &json!({"detail": "Method Not Allowed"}));
    assert_eq!(reply.header("allow"), Some("POST"));
    server.stop().await;
}

#[tokio::test]
async fn malformed_ids() {
    let server = start(config()).await;
    let admin = &server.tokens.admin;
    let plain = json!({"detail": "invalid route path parameters"});
    for path in ["/t/id/a%20b", "/t/id/a.b", "/t/id/a%2Fb", "/t/id/%FF"] {
        check(&server.get(path, admin).await, 422, &plain);
    }
    // The shared route table's rule for a session.
    check(&server.get("/t/id/%C3%A9", admin).await, 200, &json!("é"));
    for (length, status) in [(200, 200), (201, 422)] {
        let path = format!("/t/id/{}", "a".repeat(length));
        assert_eq!(server.get(&path, admin).await.status, status, "{length}");
    }
    // The other session routes have the bridge's, and its answer.
    let name = server.get("/t/session/%C3%A9_1-b", admin).await;
    check(&name, 200, &json!("é_1-b"));
    let malformed = |name: &str, id: &str| {
        json!({"detail": [{"type": "string_pattern_mismatch", "loc": ["path", name],
            "msg": "String should match pattern '^[\\w\\-]+$'", "input": id,
            "ctx": {"pattern": "^[\\w\\-]+$"}}]})
    };
    let reply = server.get("/t/session/a%20b", admin).await;
    check(&reply, 422, &malformed("session_id", "a b"));
    for (length, status) in [(200, 200), (201, 422)] {
        let path = format!("/t/session/{}", "a".repeat(length));
        assert_eq!(server.get(&path, admin).await.status, status, "{length}");
    }

    let reply = server
        .send("POST", "/worker/a%20b/hijack/probe_acquire", admin, None)
        .await;
    check(&reply, 422, &malformed("worker_id", "a b"));
    let reply = server
        .get("/worker/w1/hijack/XYZ/probe_snapshot", admin)
        .await;
    assert_eq!(reply.status, 422);
    assert_eq!(
        reply.json()["detail"][0]["loc"],
        json!(["path", "hijack_id"])
    );
    // Nobody learns anything about ids without credentials.
    assert_eq!(server.get("/t/id/a%20b", "").await.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn query_faults_are_all_listed() {
    let server = start(config()).await;
    let admin = &server.tokens.admin;
    let reply = server.get("/t/query?limit=0&limit=5", admin).await;
    check(&reply, 200, &json!([5, 0]));
    let reply = server.get("/t/query?limit=501&after_seq=x", admin).await;
    let expected = json!({"detail": [
        {"type": "less_than_equal", "loc": ["query", "limit"],
         "msg": "Input should be less than or equal to 500", "input": "501", "ctx": {"le": 500}},
        {"type": "int_parsing", "loc": ["query", "after_seq"],
         "msg": "Input should be a valid integer, unable to parse string as an integer",
         "input": "x"},
    ]});
    check(&reply, 422, &expected);
    server.stop().await;
}

#[tokio::test]
async fn bodies() {
    let server = start(config()).await;
    let bearer = format!("Bearer {}", server.tokens.admin);
    let post = |path: &'static str, kind: &'static str, body: String| {
        let (server, bearer) = (&server, &bearer);
        async move {
            let headers = [("Authorization", bearer.as_str()), ("Content-Type", kind)];
            server.raw("POST", path, &headers, &body).await
        }
    };
    let json = "application/json; charset=utf-8";
    let fault = |kind: &str, msg: &str, input: Value| json!({"detail": [{"type": kind, "loc": ["body"], "msg": msg, "input": input}]});
    let sent = json!({"b": 1, "a": "é"});
    let reply = post("/t/dict", json, sent.to_string()).await;
    assert_eq!(reply.body, r#"{"b":1,"a":"é"}"#);

    let missing = fault("missing", "Field required", Value::Null);
    check(&post("/t/dict", json, String::new()).await, 422, &missing);
    check(
        &post("/t/model", json, String::new()).await,
        200,
        &Value::Null,
    );
    let dict = fault(
        "dict_type",
        "Input should be a valid dictionary",
        json!([1]),
    );
    check(&post("/t/dict", json, "[1]".to_owned()).await, 422, &dict);
    let msg = "Input should be a valid dictionary or object to extract fields from";
    let model = fault("model_attributes_type", msg, json!(3));
    check(&post("/t/model", json, "3".to_owned()).await, 422, &model);
    let broken = fault("json_invalid", "JSON decode error", json!({}));
    check(&post("/t/dict", json, "{".to_owned()).await, 422, &broken);
    check(&post("/t/dict", json, "[".repeat(5000)).await, 422, &broken);

    // A page elsewhere can post a form or plain text with the caller's
    // cookies, but not JSON: that needs a preflight.
    let text = fault(
        "dict_type",
        "Input should be a valid dictionary",
        json!("{}"),
    );
    check(
        &post("/t/dict", "text/plain", "{}".to_owned()).await,
        422,
        &text,
    );

    let large = json!({"a": "x".repeat(2 * 1024 * 1024)}).to_string();
    let reply = post("/t/dict", json, large).await;
    check(&reply, 413, &json!({"detail": "request body too large"}));
    server.stop().await;
}

#[tokio::test]
async fn failures_do_not_show_their_cause() {
    let server = start(config()).await;
    server.add_session("s", None, "public");
    let admin = &server.tokens.admin;
    let reply = server.get("/t/panic", admin).await;
    check(&reply, 500, &json!({"detail": "Internal Server Error"}));
    let state = server.server.state();
    assert_eq!(state.metrics.get("http_requests_error_total"), 1);
    assert_eq!(state.metrics.get("http_requests_5xx_total"), 1);

    let cases = [
        (
            RegistryError::Internal("password=hunter2".into()),
            500,
            HUB_FAILED,
        ),
        (RegistryError::Invalid("bad port".into()), 422, "bad port"),
        (RegistryError::Conflict("taken".into()), 409, "taken"),
        (
            RegistryError::EgressBlocked("blocked".into()),
            422,
            "blocked",
        ),
        (RegistryError::NotFound, 404, "unknown session: s"),
        (
            RegistryError::TooManyWatchers,
            429,
            "too many watchers of this session",
        ),
        (
            RegistryError::PolicyUnavailable(PolicyGateError("no answer".to_owned())),
            503,
            "output policy unavailable",
        ),
    ];
    for (error, status, detail) in cases {
        server.registry.fail_next(error);
        let reply = server.get("/t/registry/s", admin).await;
        check(&reply, status, &json!({"detail": detail}));
    }
    let status = server.get("/t/registry/s", admin).await;
    assert_eq!(status.json()["lifecycle_state"], "stopped");
    server.stop().await;
}

#[tokio::test]
async fn unrouted_requests() {
    let server = start(config()).await;
    let missing = json!({"detail": "Not Found"});
    for path in [
        "/api/not-a-thing",
        "/definitely-not-a-route",
        "/api/health/",
    ] {
        check(&server.get(path, "").await, 404, &missing);
    }
    let refused = json!({"detail": "Method Not Allowed"});
    for (method, path, allow) in [
        ("POST", "/api/health", "GET"),
        ("DELETE", "/healthz", "GET"),
        ("OPTIONS", "/healthz", "GET"),
        ("BREW", "/healthz", "GET"),
        ("PUT", "/t/id/x", "DELETE, GET"),
    ] {
        let reply = server.send(method, path, "", None).await;
        check(&reply, 405, &refused);
        assert_eq!(reply.header("allow"), Some(allow), "{method} {path}");
    }
    let reply = server.send("HEAD", "/healthz", "", None).await;
    assert_eq!((reply.status, reply.header("allow")), (405, Some("GET")));
    server.stop().await;
}

#[tokio::test]
async fn requests_are_numbered_and_counted() {
    let server = start(config()).await;
    let ids = [("abc-123", true), ("has space", false), ("é", false)];
    for (id, kept) in ids {
        let reply = server
            .raw("GET", "/healthz", &[("X-Request-ID", id)], "")
            .await;
        let echoed = reply.header("x-request-id").unwrap();
        assert_eq!(echoed == id, kept, "{id}");
    }
    let long = "x".repeat(129);
    let reply = server
        .raw("GET", "/nowhere", &[("X-Request-ID", &long)], "")
        .await;
    assert_eq!(reply.header("x-request-id").map(str::len), Some(36));
    let metrics = &server.server.state().metrics;
    assert_eq!(metrics.get("http_requests_total"), 4);
    assert_eq!(metrics.get("http_requests_4xx_total"), 1);
    server.stop().await;
}

#[test]
fn metrics_start_at_zero() {
    let metrics = provide_uterm::server::Metrics::new();
    assert!(metrics.snapshot().keys().eq(INITIAL_METRICS));
    metrics.inc("http_requests_total", u64::MAX);
    metrics.inc("http_requests_total", 1);
    metrics.inc("another_total", 2);
    assert_eq!(metrics.get("http_requests_total"), u64::MAX);
    let text = metrics.prometheus();
    assert!(text.starts_with("# TYPE another_total counter\nanother_total 2\n"));
    assert_eq!(text.lines().count(), 2 * 27);
}

const LISTED: &str = "https://ok.example";

fn cors_config() -> UtermServerConfig {
    let mut config = config();
    // The slash is a spelling, not another origin.
    config.server.allowed_origins = vec![format!("{LISTED}/")];
    config
}

#[tokio::test]
async fn cors_preflights() {
    let server = start(cors_config()).await;
    let ask = |origin: &'static str, method: &'static str, headers: &'static str| {
        let server = &server;
        async move {
            let headers = [
                ("Origin", origin),
                ("Access-Control-Request-Method", method),
                ("Access-Control-Request-Headers", headers),
            ];
            server.raw("OPTIONS", "/api/health", &headers, "").await
        }
    };
    let reply = ask(LISTED, "POST", "authorization, X-Request-Id").await;
    assert_eq!((reply.status, reply.body.as_str()), (200, "OK"));
    for (name, value) in [
        ("access-control-allow-origin", LISTED),
        ("access-control-allow-credentials", "true"),
        ("access-control-allow-methods", "GET, POST, OPTIONS"),
        (
            "access-control-allow-headers",
            "Accept, Accept-Language, Authorization, Content-Language, Content-Type, X-Request-ID",
        ),
        ("access-control-max-age", "600"),
        ("content-type", "text/plain; charset=utf-8"),
        (
            "vary",
            "Origin, Access-Control-Request-Method, Access-Control-Request-Headers, \
             Access-Control-Request-Private-Network",
        ),
    ] {
        assert_eq!(reply.header(name), Some(value));
    }
    assert_eq!(reply.header("x-request-id"), None);
    assert!(reply.header("x-content-type-options").is_some());

    let reply = ask("https://evil.example", "PUT", "x-secret").await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.body, "Disallowed CORS origin, method, headers");
    assert_eq!(reply.header("access-control-allow-origin"), None);
    assert_eq!(server.server.state().metrics.get("http_requests_total"), 0);
    server.stop().await;

    // Without a list there is no CORS at all.
    let server = start(config()).await;
    let headers = [("Origin", LISTED), ("Access-Control-Request-Method", "GET")];
    let reply = server.raw("OPTIONS", "/api/health", &headers, "").await;
    assert_eq!(reply.status, 405);
    let reply = server.raw("GET", "/api/health", &headers, "").await;
    assert_eq!(reply.header("access-control-allow-origin"), None);
    server.stop().await;
}

#[tokio::test]
async fn cors_answers() {
    let server = start(cors_config()).await;
    for (origin, allowed) in [(LISTED, true), ("https://evil.example", false)] {
        let reply = server
            .raw("GET", "/healthz", &[("Origin", origin)], "")
            .await;
        assert_eq!(reply.status, 200);
        let sent = reply.header("access-control-allow-origin");
        assert_eq!(sent, allowed.then_some(origin));
        assert_eq!(reply.header("vary"), Some("Origin"));
        assert_eq!(
            reply.header("access-control-allow-credentials"),
            Some("true")
        );
    }
    let reply = server.get("/healthz", "").await;
    assert_eq!(reply.header("vary"), None);
    server.stop().await;
}

#[tokio::test]
async fn posture_shows_details_to_operators_only() {
    let server = start(config()).await;
    let path = "/api/security-posture";
    assert_eq!(server.get(path, "").await.status, 401);
    let coarse = json!({"environment": "production", "secure": true});
    check(&server.get(path, &server.tokens.viewer).await, 200, &coarse);
    for token in [&server.tokens.admin, &server.tokens.operator] {
        let report = server.get(path, token).await.json();
        assert_eq!(report["auth_mode"], "jwt");
        assert_eq!(report["bind_host"], "127.0.0.1");
    }
    server.stop().await;
}

/// What a restart takes, for each backend with and without a gateway.
#[tokio::test]
async fn durability_golden() {
    let corpora = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let corpus = |name: &str| -> Value {
        let text = std::fs::read_to_string(format!("{corpora}/{name}_golden.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let golden = corpus("durability");
    let key = corpus("gatewaypass")["keys"]["office"]["public_pem"].take();
    let path = golden["path"].as_str().unwrap();
    let servers = golden["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 4);
    for case in servers {
        let mut config = config();
        config.control_plane.backend = match case["backend"].as_str().unwrap() {
            "sqlite" => ControlPlaneBackend::Sqlite,
            _ => ControlPlaneBackend::Memory,
        };
        if case["gateway"] == true {
            let office = ConfigValue::from(&json!({"id": "office", "public_key": key}));
            config.auth.gateways = vec![GatewayConfig::from_value(&office).unwrap()];
        }
        let server = start(config).await;
        assert_eq!(server.get(path, "").await.status, 401);
        let reply = server.get(path, &server.tokens.viewer).await;
        // As text: the keys come in the order of the reference.
        assert_eq!(reply.body, case["said"].to_string());
        server.stop().await;
    }
}

#[tokio::test]
async fn health_lists_features() {
    let mut all = config();
    all.session_persistence.persist_capture = true;
    all.session_persistence.previous_keep_days = 7;
    all.pam.capture_socket_mode = CaptureSocketMode::OwnerAndGroup;
    all.pam.mode = provide_uterm::serverconfig::PamMode::Capture;
    let cases = [
        (config(), json!(["viewers.revoke.subject"])),
        (
            all,
            json!([
                "viewers.revoke.subject",
                "sessions.capture.persist",
                "sessions.previous",
                "sessions.previous.owner",
                "capture.socket_mode",
                "sessions.capture.owner.pam_user",
                "capture.input",
                "sessions.capture.adopt",
            ]),
        ),
    ];
    for (config, features) in cases {
        let server =
            TestServer::start_with(config, |builder| builder.version("9.9.9".to_owned())).await;
        server.add_session("s", None, "public");
        let health = server.get("/api/health", "").await.json();
        assert_eq!(health["features"], features);
        assert_eq!(health["version"], "9.9.9");
        assert_eq!(health["active_sessions"], 1);
        server.stop().await;
    }
}
