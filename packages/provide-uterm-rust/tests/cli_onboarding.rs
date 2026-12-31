// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Integration tests for onboarding CLI commands: `doctor`, `mcp-config`, and `open`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod cli_support;
mod server_support;

use std::net::TcpListener;

use cli_support::uterm;
use serde_json::{json, Value};
use server_support::{config, TestServer};

#[tokio::test]
async fn doctor_reports_checks_and_detects_busy_port() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let port_arg = port.to_string();

    let (code, out, err) = uterm(&["doctor", "--port", &port_arg]).await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(err.is_empty(), "{err}");
    for expected in ["runtime", "pty", "server", "frontend", "port", "dev-token"] {
        assert!(out.contains(expected), "missing {expected} in:\n{out}");
    }
    assert!(out.contains("[WARN] port"), "{out}");
    assert!(out.contains("in use"), "{out}");

    drop(listener);
    let (code, out, _) = uterm(&["doctor", "--port", &port_arg]).await;
    assert_eq!(code, 0);
    assert!(out.contains("[PASS] port"), "{out}");
    assert!(out.contains("is available"), "{out}");
}

#[tokio::test]
async fn mcp_config_prints_valid_snippet_and_validates_role() {
    let (code, out, err) = uterm(&["mcp-config"]).await;
    assert_eq!((code, err.as_str()), (0, ""));
    let parsed: Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(
        parsed,
        json!({
            "mcpServers": {
                "uterm": {
                    "command": "uterm-mcp",
                    "args": ["--url", "http://127.0.0.1:8780", "--role", "viewer"]
                }
            }
        })
    );

    let (code, out, err) = uterm(&[
        "mcp-config",
        "--url",
        "http://localhost:9123/",
        "--role",
        "admin",
    ])
    .await;
    assert_eq!((code, err.as_str()), (0, ""));
    let parsed: Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(
        parsed["mcpServers"]["uterm"]["args"],
        json!(["--url", "http://localhost:9123", "--role", "admin"])
    );

    let (code, _, _) = uterm(&["mcp-config", "--role", "invalid-role"]).await;
    assert_eq!(code, 2);
}

#[tokio::test]
async fn open_mints_loopback_ticket_and_rejects_remote_or_invalid_auth() {
    let server = TestServer::start(config()).await;

    // Valid loopback mint with --no-browser.
    let (code, out, err) = uterm(&[
        "open",
        "--url",
        &server.base_url,
        "--token",
        &server.tokens.admin,
        "--no-browser",
    ])
    .await;
    assert_eq!(code, 0, "stderr: {err}");
    let printed = out.trim();
    let expected_prefix = format!("{}/app/?ticket=", server.base_url);
    assert!(
        printed.starts_with(&expected_prefix),
        "unexpected URL: {printed}"
    );

    // Exchanging the printed URL sets the HttpOnly SameSite=Strict cookie.
    let rel_path = printed.strip_prefix(&server.base_url).unwrap();
    let reply = server.get(rel_path, "").await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(reply.header("location"), Some("/app/"));

    // Rejects non-loopback URL.
    let (code, _, err) = uterm(&[
        "open",
        "--url",
        "https://example.com:8780",
        "--token",
        &server.tokens.admin,
        "--no-browser",
    ])
    .await;
    assert_eq!(code, 1);
    assert!(err.contains("loopback"), "{err}");

    // Rejects invalid bearer token (HTTP 401).
    let (code, _, err) = uterm(&[
        "open",
        "--url",
        &server.base_url,
        "--token",
        "invalid-token",
        "--no-browser",
    ])
    .await;
    assert_eq!(code, 1);
    assert!(err.contains("HTTP 401"), "{err}");

    server.stop().await;
}

#[test]
fn open_requires_a_plain_loopback_base() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../provide-uterm-ts/testdata/open_golden.json"
    ))
    .unwrap();
    for base in cases["invalid_bases"].as_array().unwrap() {
        assert!(provide_uterm::cli::validate_loopback_url(base.as_str().unwrap()).is_err());
    }
}

#[tokio::test]
async fn doctor_json_reports_a_busy_port_without_failing() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let (code, out, err) = uterm(&["doctor", "--port", &port, "--json"]).await;
    assert_eq!(code, 0, "{err}");
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["ok"], true);
    let checks = report["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 6);
    for (check, name) in
        checks
            .iter()
            .zip(["runtime", "pty", "server", "frontend", "port", "dev-token"])
    {
        assert_eq!(check["name"], name);
        assert!(!check["message"].as_str().unwrap().is_empty());
        assert!(matches!(check["status"].as_str(), Some("PASS" | "WARN")));
    }
    assert_eq!(checks[4]["status"], "WARN");
}
