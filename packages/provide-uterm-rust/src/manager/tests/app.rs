// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::json;

use super::*;
use crate::manager::config::MAX_CONFIG_BYTES;
use crate::manager::{create_manager_app, ConfigError, ManagerApp, ManagerError, MAX_AGENTS_LIMIT};

/// Builds an app over a temporary directory.
fn app(vars: &[(&str, &str)], adjust: impl FnOnce(&mut ManagerConfig)) -> ManagerApp {
    try_app(vars, adjust).unwrap()
}

fn temporary() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn try_app(
    vars: &[(&str, &str)],
    adjust: impl FnOnce(&mut ManagerConfig),
) -> Result<ManagerApp, ManagerError> {
    let dir = temporary();
    let mut config = config_in(dir.path());
    adjust(&mut config);
    let options = ManagerOptions {
        environment: environment(vars),
        ..ManagerOptions::default()
    };
    create_manager_app(config, options)
}

#[tokio::test]
async fn a_loopback_manager_needs_no_token() {
    let app = app(&[], |_| ());
    let (status, body) = send(app.router, "GET", "/health", "").await;
    assert_eq!((status, body), (200, json!({"status": "ok"})));
}

#[tokio::test]
async fn a_token_is_enforced_once_set() {
    let app = app(&[("UTERM_MANAGER_API_TOKEN", "tok")], |_| ());
    let (status, body) = send(app.router.clone(), "GET", "/agents", "").await;
    assert_eq!((status, body), (401, json!({"error": "Unauthorized"})));
    let (status, _) = send(app.router.clone(), "GET", "/not-a-thing", "").await;
    assert_eq!(status, 401, "routes are not revealed");
    let mut request = request("GET", "/agents", "");
    let token = "Bearer tok".parse().unwrap();
    request.headers_mut().insert("Authorization", token);
    assert_eq!(respond(app.router, request).await.0, 200);
}

#[test]
fn refuses_to_start_exposed() {
    let error = |vars: &[_], adjust: fn(&mut ManagerConfig)| {
        try_app(vars, adjust)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    };
    assert!(error(&[], |c| c.cors_origins.clear()).contains("empty"));
    assert!(error(&[], |c| c.cors_origins.push("*".into())).contains("wildcard"));
    assert!(error(&[("UTERM_CORS_ORIGINS", "http://a, *")], |_| ()).contains("wildcard"));
    let exposed = error(&[], |c| c.host = "0.0.0.0".into());
    assert!(exposed.contains("UTERM_MANAGER_API_TOKEN"), "{exposed}");
    assert!(error(&[], |c| c.spawn_policy_webhook_url = "nope".into()).contains("webhook"));
    assert!(error(&[], |c| c.worker_env_prefix.clear()).contains("worker_env_prefix"));
    let proxy = error(&[], |c| {
        c.egress_proxy_url = Some("ftp://hunter2@p:1".into());
    });
    assert_eq!(
        proxy,
        "manager config: egress_proxy_url must use http or https"
    );
}

#[tokio::test]
async fn a_refusal_event_keeps_the_requested_path_private() {
    use super::super::log::capture;
    let data = std::fs::read_to_string("../../spec/manager_diagnostics.json").unwrap();
    let fixture: Value = serde_json::from_str(&data).unwrap();
    let router = app(&[], |_| {}).router;
    let mut denied = request("GET", fixture["path"].as_str().unwrap(), "");
    denied
        .headers_mut()
        .insert("origin", "null".parse().unwrap());
    capture::take();
    let (status, _, _) = respond(router, denied).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let logged = capture::take();
    assert!(logged.contains(fixture["refusal_event"].as_str().unwrap()));
    assert!(!logged.contains(fixture["marker"].as_str().unwrap()));
}

async fn cors(router: Router, method: &str, origin: &str) -> (u16, Object) {
    let mut request = request(method, "/health", "");
    request
        .headers_mut()
        .insert("Origin", origin.parse().unwrap());
    let (status, headers, _) = respond(router, request).await;
    (status.as_u16(), headers)
}

#[tokio::test]
async fn only_listed_origins_get_credentialed_access() {
    let vars = [
        ("UTERM_CORS_ORIGINS", "http://a.example, http://b.example"),
        ("UTERM_MANAGER_API_TOKEN", "tok"),
    ];
    let router = app(&vars, |c| {
        c.spawn_policy_webhook_url = "http://localhost:9/d".into();
    })
    .router;
    let (status, headers) = cors(router.clone(), "OPTIONS", "http://b.example").await;
    assert_eq!(status, 200, "a preflight carries no token");
    assert_eq!(headers["access-control-allow-origin"], "http://b.example");
    assert_eq!(headers["access-control-allow-credentials"], "true");
    assert_eq!(
        headers["access-control-allow-methods"],
        "GET, POST, PUT, DELETE, OPTIONS"
    );
    assert_eq!(headers["access-control-allow-headers"], "*");
    assert_eq!(headers["vary"], "Origin");

    // The browser must be able to read the refusal.
    let (status, headers) = cors(router.clone(), "GET", "http://a.example").await;
    assert_eq!(status, 401);
    assert_eq!(headers["access-control-allow-origin"], "http://a.example");
    assert!(!headers.contains_key("access-control-allow-methods"));

    for origin in ["http://evil.example", "http://a.example.evil", "null"] {
        let (_, headers) = cors(router.clone(), "OPTIONS", origin).await;
        assert!(
            !headers.contains_key("access-control-allow-origin"),
            "{origin}"
        );
    }
}

#[test]
fn default_config_matches_the_reference() {
    let config = ManagerConfig::default();
    assert_eq!((config.host.as_str(), config.port), ("127.0.0.1", 2272));
    assert_eq!(config.max_agents, 200);
    assert_eq!(config.auth_token_env_var, "UTERM_MANAGER_API_TOKEN");
    assert_eq!(config.cors_origins.len(), 1);
    assert!(config.validate().is_ok() && config.unsupported().is_empty());
}

#[test]
fn a_config_file_is_validated() {
    let read = |value: Value| ManagerConfig::from_json(value.to_string().as_bytes());
    let config = read(json!({"port": 0, "max_agents": 3, "unknown": true})).unwrap();
    assert_eq!((config.port, config.max_agents), (0, 3));
    for bad in [
        json!({"host": ""}),
        json!({"host": "a b"}),
        json!({"port": 65536}),
        json!({"port": "80"}),
        json!({"max_agents": -1}),
        json!({"max_agents": MAX_AGENTS_LIMIT + 1}),
        json!({"heartbeat_timeout_s": -1}),
        json!({"save_interval_s": 1e300}),
        json!({"health_check_interval_s": u64::MAX}),
        json!({"log_level": "loud"}),
        json!({"state_file": "a\u{0}b"}),
        json!({"auth_token_env_var": ""}),
        json!({"auth_token_env_var": "A=B"}),
        json!({"auth_worker_token_env_var": "1X"}),
        json!({"worker_env_prefix": ""}),
        json!([]),
    ] {
        assert!(read(bad.clone()).is_err(), "{bad}");
    }
    let padded = vec![b' '; MAX_CONFIG_BYTES + 1];
    let oversized = ManagerConfig::from_json(&padded);
    assert!(matches!(oversized, Err(ConfigError::TooLarge)));
    // The parser would quote the value, and it may be a misplaced secret.
    let error = read(json!({"port": "hunter2"})).unwrap_err().to_string();
    assert!(!error.contains("hunter2"), "{error}");
}

#[test]
fn features_not_applied_are_named() {
    let config = ManagerConfig {
        worker_rlimit_as_mb: 512,
        spawn_policy_webhook_secret: "hunter2".to_owned(), // pragma: allowlist secret
        egress_proxy_url: Some("http://hunter2@proxy.example:1".to_owned()),
        ..ManagerConfig::default()
    };
    assert_eq!(config.unsupported(), ["worker_rlimit_as_mb"]);
    assert!(!format!("{config:?}").contains("hunter2"));
}

#[test]
fn arguments_override_the_config() {
    let mut config = ManagerConfig::default();
    let args = [
        "--port",
        "99",
        "--other",
        "--host",
        "::1",
        "--log-level",
        "debug",
        "--port",
    ];
    config.apply_args(&args).unwrap();
    assert_eq!((config.host.as_str(), config.port), ("::1", 99));
    assert_eq!(config.log_level, "debug");
    for port in ["-1", "65536", "x", ""] {
        assert!(config.apply_args(&["--port", port]).is_err(), "{port}");
    }
}

#[tokio::test]
async fn the_policy_webhook_is_asked_through_the_proxy() {
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = proxy.local_addr().unwrap();
    let app = app(&[], |c| {
        c.spawn_policy_webhook_url = "http://policy.example/in".into();
        c.egress_proxy_url = Some(format!("http://{address}"));
    });
    let gate = Arc::clone(&app.manager.options.policy_gate);
    let config = Object::new();
    let asking = gate.intercept_spawn("a", "c", &config);
    let hearing = async {
        let (stream, _) = proxy.accept().await.unwrap();
        let mut line = String::new();
        let mut stream = tokio::io::BufReader::new(stream);
        tokio::io::AsyncBufReadExt::read_line(&mut stream, &mut line)
            .await
            .unwrap();
        line
    };
    let (allowed, line) = tokio::join!(asking, hearing);
    assert_eq!(line, "POST http://policy.example/in HTTP/1.1\r\n");
    assert!(!allowed);
}
