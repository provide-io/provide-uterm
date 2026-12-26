// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the vectors captured from the Python manager.

#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header::HOST, Request};
use provide_uterm::manager::{
    create_manager_app, derive_agent_token, extract_request_token, extract_self_report_agent_id,
    parse_agent_index, setup_auth, trim_to_latest_epoch, AgentManager, AuthPolicy, Environment,
    ManagerConfig, ManagerOptions, RequestToken, TimeseriesManager, ALLOW_UNAUTH_ENV_VAR,
};
use serde_json::{json, Map, Value};
use tempfile::TempDir;
use tower::ServiceExt;

const OPERATOR_VAR: &str = "UTERM_MANAGER_API_TOKEN";
const WORKER_VAR: &str = "UTERM_MANAGER_WORKER_TOKEN";

fn golden(name: &str) -> Value {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{dir}/{name}_golden.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn cases<'a>(golden: &'a Value, key: &str) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert!(!cases.is_empty(), "{key}");
    cases
}

fn text<'a>(case: &'a Value, key: &str) -> &'a str {
    case[key].as_str().unwrap()
}

fn config_in(dir: &TempDir) -> ManagerConfig {
    let path = |name: &str| dir.path().join(name).display().to_string();
    ManagerConfig {
        log_dir: path("workers"),
        timeseries_dir: path("metrics"),
        state_file: path("state.json"),
        ..ManagerConfig::default()
    }
}

fn environment(vars: &[(&str, &str)]) -> Environment {
    let vars = vars.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
    Environment::Fixed(vars.collect())
}

fn manager(config: ManagerConfig, vars: &[(&str, &str)]) -> Arc<AgentManager> {
    let options = ManagerOptions {
        environment: environment(vars),
        ..ManagerOptions::default()
    };
    AgentManager::new(config, options)
}

/// The request an ASGI scope stands for. A WebSocket one is an upgrade.
fn request(scope: &Value) -> Request<Body> {
    let path = scope["path"].as_str().unwrap_or("/");
    let uri = format!("{path}?{}", text(scope, "query_string"));
    let mut builder = Request::builder()
        .method(scope["method"].as_str().unwrap_or("GET"))
        .uri(uri);
    if scope["type"] == "websocket" {
        builder = builder.header("upgrade", "websocket");
    }
    for header in scope["headers"].as_array().unwrap() {
        builder = builder.header(header[0].as_str().unwrap(), header[1].as_str().unwrap());
    }
    builder.body(Body::empty()).unwrap()
}

#[test]
fn derived_tokens() {
    let golden = golden("manager_auth");
    for case in cases(&golden, "derived") {
        let token = derive_agent_token(text(case, "secret"), text(case, "agent_id"));
        assert_eq!(token, text(case, "token"), "{case}");
    }
}

#[test]
fn self_report_routes() {
    let golden = golden("manager_auth");
    for case in cases(&golden, "routes") {
        let agent_id = extract_self_report_agent_id(text(case, "path"), text(case, "method"));
        assert_eq!(agent_id, case["agent_id"].as_str(), "{case}");
    }
}

/// The token a vector names in words.
fn named_token(golden: &Value, name: &str) -> String {
    let operator = text(golden, "operator_token");
    let derived = |secret: &str, agent_id: &str| derive_agent_token(secret, agent_id);
    let secret = text(golden, "secret");
    match name {
        "the operator token" => operator.to_owned(),
        "a token that is nearly the operator's" => format!("{operator} "),
        "the operator token in capitals" => operator.to_uppercase(),
        "the fleet token" => text(golden, "fleet_token").to_owned(),
        "this agent's own derived token" | "a derived token" => derived(secret, "agent-1"),
        "another agent's derived token" => derived(secret, "agent-2"),
        "a token derived under the wrong secret" => derived("other-secret", "agent-1"),
        "a token that is not ASCII" => "r\u{e9}sum\u{e9}".to_owned(),
        "no token at all" | "nothing" => String::new(),
        other => panic!("unknown token {other:?}"),
    }
}

#[test]
fn authorization() {
    let golden = golden("manager_auth");
    let policy = |fleet: bool, secret: bool, enforce: bool| AuthPolicy {
        token: text(&golden, "operator_token").to_owned(),
        worker_token: fleet.then(|| text(&golden, "fleet_token").to_owned()),
        worker_secret: secret.then(|| text(&golden, "secret").to_owned()),
        enforce_per_agent: enforce,
        ..AuthPolicy::default()
    };
    for case in cases(&golden, "authorized") {
        let flag = |key: &str| case[key].as_bool().unwrap();
        let policy = policy(true, flag("has_secret"), flag("enforce_per_agent"));
        let token = named_token(&golden, text(case, "token"));
        let got = policy.is_authorized(&token, text(case, "path"), text(case, "method"));
        assert_eq!(got, flag("authorized"), "{case}");
    }
    for case in cases(&golden, "no_fleet_token") {
        let token = named_token(&golden, text(case, "token"));
        let got =
            policy(false, false, false).is_authorized(&token, "/agent/agent-1/status", "POST");
        assert_eq!(got, case["authorized"].as_bool().unwrap(), "{case}");
    }
}

#[test]
fn request_tokens() {
    let golden = golden("manager_auth");
    for case in cases(&golden, "extracted") {
        let expected = if case["pass_through"] == true {
            RequestToken::PassThrough
        } else {
            RequestToken::Presented(text(case, "token").to_owned())
        };
        assert_eq!(
            extract_request_token(&request(&case["scope"])),
            expected,
            "{case}"
        );
    }
}

/// Runs the vectors through the whole app: a refusal is the only thing that
/// answers 401. Lifespan messages have no HTTP counterpart, and a WebSocket is
/// refused before the upgrade rather than closed after it.
#[tokio::test]
async fn requests_through_the_app() {
    let golden = golden("manager_auth");
    let dir = tempfile::tempdir().unwrap();
    let config = ManagerConfig {
        auth_public_paths: vec!["/health".to_owned()],
        auth_public_prefixes: vec!["/static/".to_owned()],
        ..config_in(&dir)
    };
    let options = ManagerOptions {
        environment: environment(&[
            (OPERATOR_VAR, text(&golden, "operator_token")),
            (WORKER_VAR, text(&golden, "secret")),
        ]),
        ..ManagerOptions::default()
    };
    let app = create_manager_app(config, options).unwrap();
    let requests = cases(&golden, "requests").iter();
    for case in requests.filter(|case| case["scope"]["type"] != "lifespan") {
        let sent = app.router.clone().oneshot(request(&case["scope"])).await;
        let response = sent.unwrap();
        let reached = response.status() != 401;
        assert_eq!(reached, case["reached_inner"].as_bool().unwrap(), "{case}");
        if !reached {
            let body = axum::body::to_bytes(response.into_body(), 1024).await;
            assert_eq!(body.unwrap(), r#"{"error":"Unauthorized"}"#);
        }
    }
}

/// Every route of the reference, called with nothing to say who calls. Its
/// sockets are not among this port's.
#[tokio::test]
async fn a_stranger_is_answered_as_by_the_reference() {
    let golden = golden("routeaccess");
    let rows = cases(&golden, "manager");
    assert_eq!(rows.len(), 38);
    let dir = tempfile::tempdir().unwrap();
    let options = ManagerOptions {
        environment: environment(&[(OPERATOR_VAR, "operator-token")]),
        ..ManagerOptions::default()
    };
    let app = create_manager_app(config_in(&dir), options).unwrap();
    for row in rows.iter().filter(|row| row["method"] != "WS") {
        let request = Request::builder()
            .method(text(row, "method"))
            .uri(text(row, "path").replace("{agent_id}", "s1"))
            .body(Body::empty());
        let response = app.router.clone().oneshot(request.unwrap()).await.unwrap();
        assert_eq!(json!(response.status().as_u16()), row["status"], "{row}");
    }
}

/// Without a token the manager listens where nobody else can reach it, or not
/// at all.
#[test]
fn starts() {
    let golden = golden("manager_auth");
    let rows = cases(&golden, "starts");
    assert_eq!(rows.len(), 20);
    for row in rows {
        let config = ManagerConfig {
            host: text(row, "host").to_owned(),
            ..ManagerConfig::default()
        };
        let vars: Vec<_> = [
            (OPERATOR_VAR, row["token"].as_str()),
            (ALLOW_UNAUTH_ENV_VAR, row["allow_unauthenticated"].as_str()),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect();
        let start = match setup_auth(&config, &environment(&vars)) {
            Ok(Some(_)) => "authenticated",
            Ok(None) => "open",
            Err(_) => "refused",
        };
        assert_eq!(start, row["start"], "{row}");
    }
}

#[test]
fn agent_indexes() {
    for case in cases(&golden("managerprocess"), "parsed") {
        assert_eq!(
            parse_agent_index(text(case, "id")),
            case["index"].as_u64(),
            "{case}"
        );
    }
}

/// Agents and processes are one set of known ids here; the unit tests tell
/// them apart.
#[test]
fn allocated_ids() {
    for case in cases(&golden("managerprocess"), "allocations") {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir);
        let known = ["agents", "processes"].map(|key| case[key].as_array().unwrap());
        let known = known.into_iter().flatten();
        let agents: Map<String, Value> = known
            .map(|id| (id.as_str().unwrap().to_owned(), json!({})))
            .collect();
        std::fs::write(&config.state_file, json!({"agents": agents}).to_string()).unwrap();
        let manager = manager(config, &[]);
        manager.load_state();
        assert_eq!(
            Some(manager.sync_next_agent_index()),
            case["next_index"].as_u64()
        );
        for id in case["allocated"].as_array().unwrap() {
            assert_eq!(manager.allocate_agent_id(), id.as_str().unwrap(), "{case}");
        }
    }
}

#[test]
fn worker_tokens() {
    let golden = golden("managerprocess");
    assert_eq!(text(&golden, "operator_var"), OPERATOR_VAR);
    assert_eq!(text(&golden, "worker_var"), WORKER_VAR);
    for case in cases(&golden, "scoped") {
        let dir = tempfile::tempdir().unwrap();
        let vars = [(WORKER_VAR, text(case, "worker_token"))];
        let manager = manager(config_in(&dir), &vars);
        let read = |key: &str| -> BTreeMap<String, String> {
            serde_json::from_value(case[key].clone()).unwrap()
        };
        let mut env = read("env");
        manager.scope_worker_tokens(&mut env, text(case, "agent_id"));
        assert_eq!(env, read("scoped"), "{case}");
    }
}

fn rows(value: &Value) -> Vec<Map<String, Value>> {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn epochs() {
    for case in cases(&golden("timeseries"), "epochs") {
        let trimmed = trim_to_latest_epoch(rows(&case["rows"]));
        assert_eq!(trimmed, rows(&case["trimmed"]), "{case}");
    }
}

#[test]
fn tails() {
    let golden = golden("timeseries");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let series = TimeseriesManager::new(path, 1, None, Arc::new(|| 5.0));
    assert_eq!(series.read_tail(10), rows(&golden["missing_file"]));
    for case in cases(&golden, "tails") {
        std::fs::write(series.path(), text(case, "contents")).unwrap();
        let tail = series.read_tail(case["limit"].as_i64().unwrap());
        assert_eq!(tail, rows(&case["rows"]), "{case}");
    }
}

/// Replays `manager_support/gen_report_golden.py`. A status refusal uses the
/// envelope of a register refusal rather than the reference framework's.
#[tokio::test]
async fn worker_reports() {
    let golden = include_str!("manager_support/report_golden.json");
    let golden: Value = serde_json::from_str(golden).unwrap();
    for route in ["register", "status"] {
        for case in cases(&golden, route) {
            let dir = tempfile::tempdir().unwrap();
            let options = ManagerOptions {
                environment: environment(&[]),
                ..ManagerOptions::default()
            };
            let app = create_manager_app(config_in(&dir), options).unwrap();
            let request = Request::post(format!("/agent/agent_001/{route}"))
                .header(HOST, "localhost")
                .body(Body::from(case["body"].to_string()));
            let response = app.router.oneshot(request.unwrap()).await.unwrap();
            assert_eq!(response.status().as_u16(), case["status"], "{route} {case}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
            let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
            if case["status"] == 422 {
                assert_eq!(body["error"], "invalid agent status");
                assert_eq!(body["detail"], case["detail"], "{route} {case}");
                assert_eq!(app.manager.swarm_status().total_agents, 0);
            } else if route == "register" {
                let agent = app.manager.swarm_status().agents.remove(0).to_map();
                for (field, stored) in case["stored"].as_object().unwrap() {
                    let same = match stored.as_f64() {
                        Some(number) => agent[field].as_f64() == Some(number),
                        None => agent[field] == *stored,
                    };
                    assert!(same, "{case}: {}", agent[field]);
                }
            }
        }
    }
}
