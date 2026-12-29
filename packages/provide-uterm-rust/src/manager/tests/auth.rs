// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use axum::http::header::HeaderName;
use axum::middleware::from_fn_with_state;

use super::*;
use crate::manager::auth::require_token;
use crate::manager::{
    derive_agent_token, extract_request_token, is_loopback_bind, setup_auth, AuthPolicy,
    ManagerError, RequestToken, ALLOW_UNAUTH_ENV_VAR,
};

fn policy() -> AuthPolicy {
    AuthPolicy {
        token: "secret".to_owned(), // pragma: allowlist secret
        public_paths: ["/dashboard".to_owned()].into(),
        public_prefixes: vec!["/static/".to_owned()],
        ..AuthPolicy::default()
    }
}

fn worker_policy(enforce_per_agent: bool) -> AuthPolicy {
    AuthPolicy {
        token: "op".to_owned(),
        worker_token: Some("fleet".to_owned()),
        worker_secret: Some("fleet".to_owned()),
        enforce_per_agent,
        ..AuthPolicy::default()
    }
}

/// The status a route answering 204 to everything gives behind `policy`.
async fn status(policy: AuthPolicy, method: &str, path: &str, headers: &[(&str, &str)]) -> u16 {
    let router = Router::new()
        .fallback(|| async { StatusCode::NO_CONTENT })
        .layer(from_fn_with_state(Arc::new(policy), require_token));
    let mut request = request(method, path, "");
    for (name, value) in headers {
        let name: HeaderName = name.parse().unwrap();
        request.headers_mut().insert(name, value.parse().unwrap());
    }
    respond(router, request).await.0.as_u16()
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[tokio::test]
async fn public_paths_and_preflights_need_no_token() {
    for (method, path) in [
        ("GET", "/dashboard"),
        ("GET", "/static/app.js"),
        ("OPTIONS", "/agents"),
    ] {
        assert_eq!(
            status(policy(), method, path, &[]).await,
            204,
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn either_header_carries_the_token() {
    for header in [
        ("Authorization", "Bearer secret"),
        ("X-Api-Token", "secret"),
    ] {
        assert_eq!(status(policy(), "GET", "/agents", &[header]).await, 204);
    }
}

#[tokio::test]
async fn wrong_and_missing_tokens_are_refused() {
    for headers in [
        &[("Authorization", "Bearer wrong")][..],
        &[("Authorization", "secret")],
        &[("Authorization", "Bearer secret2")],
        &[],
    ] {
        assert_eq!(status(policy(), "GET", "/agents", headers).await, 401);
    }
    let unset = AuthPolicy::default();
    assert_eq!(
        status(unset, "GET", "/agents", &[]).await,
        401,
        "no token is not a token"
    );
}

#[tokio::test]
async fn a_worker_may_only_report_on_itself() {
    let derived = bearer(&derive_agent_token("fleet", "agent_001"));
    for (enforce, method, path, token, expected) in [
        (
            false,
            "POST",
            "/agent/agent_001/status",
            derived.as_str(),
            204,
        ),
        (true, "POST", "/agent/agent_001/register", &derived, 204),
        (false, "POST", "/agent/agent_002/status", &derived, 401),
        (false, "GET", "/agent/agent_001/status", &derived, 401),
        (
            false,
            "POST",
            "/agent/agent_001/register",
            "Bearer fleet",
            204,
        ),
        (true, "POST", "/agent/agent_001/status", "Bearer fleet", 401),
        (false, "GET", "/agents", "Bearer fleet", 401),
    ] {
        let headers = [("Authorization", token)];
        let got = status(worker_policy(enforce), method, path, &headers).await;
        assert_eq!(got, expected, "{enforce} {method} {path}");
    }
}

/// The router matches on the encoded path; the policy must see the same agent.
#[tokio::test]
async fn an_encoded_path_does_not_change_who_is_named() {
    let derived = bearer(&derive_agent_token("fleet", "agent_001"));
    let headers = [("Authorization", derived.as_str())];
    let encoded = "/agent/agent_00%31/status";
    assert_eq!(
        status(worker_policy(true), "POST", encoded, &headers).await,
        204
    );
    let smuggled = "/agent/agent_001%2Fstatus/pause";
    assert_eq!(
        status(worker_policy(true), "POST", smuggled, &headers).await,
        401
    );
}

#[test]
fn a_websocket_carries_its_token_in_the_query() {
    let mut request = request("GET", "/ws?a=1&token=ws%20tok&token=second", "");
    let headers = request.headers_mut();
    headers.insert("Upgrade", "WebSocket".parse().unwrap());
    let token = RequestToken::Presented("ws tok".to_owned());
    assert_eq!(extract_request_token(&request), token);
}

#[test]
fn authentication_is_only_skipped_where_it_is_safe() {
    let on = |host: &str, vars: &[(&str, &str)]| {
        let config = ManagerConfig {
            host: host.to_owned(),
            enforce_per_agent_worker_token: true,
            ..ManagerConfig::default()
        };
        setup_auth(&config, &environment(vars))
    };
    assert!(on("127.0.0.1", &[]).unwrap().is_none());
    let refused = on("0.0.0.0", &[]);
    assert!(matches!(
        refused,
        Err(ManagerError::AuthTokenRequired { .. })
    ));
    assert!(on("0.0.0.0", &[(ALLOW_UNAUTH_ENV_VAR, "0")]).is_err());
    assert!(on("0.0.0.0", &[(ALLOW_UNAUTH_ENV_VAR, " Yes ")])
        .unwrap()
        .is_none());

    let policy = on(
        "0.0.0.0",
        &[
            ("UTERM_MANAGER_API_TOKEN", "operator-tok"),
            ("UTERM_MANAGER_WORKER_TOKEN", "worker-tok"),
        ],
    );
    let policy = policy.unwrap().unwrap();
    assert_eq!(policy.token, "operator-tok");
    assert_eq!(policy.worker_token.as_deref(), Some("worker-tok"));
    assert!(policy.enforce_per_agent);
    let shown = format!("{policy:?}");
    assert!(!shown.contains("-tok"), "{shown}");
}

#[test]
fn only_loopback_hosts_are_loopback() {
    for host in ["127.0.0.1", "localhost", "::1", " LOCALHOST "] {
        assert!(is_loopback_bind(host), "{host}");
    }
    for host in ["", "0.0.0.0", "10.0.0.5"] {
        assert!(!is_loopback_bind(host), "{host}");
    }
}
