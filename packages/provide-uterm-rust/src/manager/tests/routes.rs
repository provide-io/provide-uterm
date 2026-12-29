// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::json;

use super::*;
use crate::server::MAX_BODY_BYTES;

#[tokio::test]
async fn status_routes_answer() {
    let fixture = Fixture::new();
    assert_eq!(fixture.get("/health").await, (200, json!({"status": "ok"})));
    let (status, body) = fixture.get("/swarm/status").await;
    assert_eq!((status, &body["total_agents"]), (200, &json!(0)));
    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agents",
            "bust_respawn",
            "completed",
            "desired_agents",
            "errors",
            "running",
            "stopped",
            "swarm_paused",
            "timeseries_file",
            "timeseries_interval_seconds",
            "timeseries_samples",
            "total_agents",
            "uptime_seconds",
        ]
    );
}

#[tokio::test]
async fn timeseries_routes_answer() {
    let fixture = Fixture::new();
    let (status, info) = fixture.get("/swarm/timeseries/info").await;
    assert_eq!((status, &info["samples"]), (200, &json!(0)));
    assert_eq!(info["interval_seconds"], 20);
    fixture
        .timeseries()
        .write_sample(&fixture.swarm_status(), "startup");
    for query in ["", "?limit=10", "?limit=x", "?limit=-5"] {
        let (status, body) = fixture
            .get(&format!("/swarm/timeseries/recent{query}"))
            .await;
        assert_eq!((status, &body["info"]), (200, &info));
        assert_eq!(body["rows"][0]["reason"], "startup");
    }
    for (query, window) in [
        ("", 120),
        ("?window_minutes=60", 60),
        ("?window_minutes=x", 120),
    ] {
        let summary = fixture
            .get(&format!("/swarm/timeseries/summary{query}"))
            .await;
        let error = "no timeseries plugin configured";
        let expected = json!({"window_minutes": window, "rows": 0, "error": error});
        assert_eq!(summary, (200, expected));
    }
}

/// Refusals no route made use the reference framework's own envelope.
#[tokio::test]
async fn unrouted_requests_use_the_detail_envelope() {
    let fixture = Fixture::new();
    for (method, target, status, detail) in [
        ("GET", "/not-a-thing", 404, "Not Found"),
        ("GET", "/swarm/not-a-thing", 404, "Not Found"),
        ("POST", "/health", 405, "Method Not Allowed"),
        ("DELETE", "/agents", 405, "Method Not Allowed"),
    ] {
        let sent = respond(fixture.router(), request(method, target, "")).await;
        let (got, headers, body) = sent;
        assert_eq!(got.as_u16(), status, "{method} {target}");
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(body, json!({"detail": detail}).to_string());
        if status == 405 {
            assert!(headers["allow"].as_str().unwrap().contains("GET"));
        }
    }
    let (status, body) = fixture.get("/agent/nope/status").await;
    assert_eq!(
        (status, body),
        (404, json!({"error": "Agent nope not found"}))
    );
}

#[tokio::test]
async fn swarm_controls_answer() {
    let fixture = Fixture::new();
    fixture.seed("agent_001");
    for (path, expected) in [
        ("kill-all", json!({"killed": [], "count": 0})),
        ("pause", json!({"paused": true, "affected": 1})),
        ("resume", json!({"paused": false, "resumed": 1})),
        ("prune", json!({"pruned": 0, "remaining": 1})),
        ("clear", json!({"cleared": 1})),
    ] {
        let answer = fixture.post(&format!("/swarm/{path}"), "{}").await;
        assert_eq!(answer, (200, expected), "{path}");
    }
    // Named, toggled, and toggled by a body that says nothing usable.
    for (body, enabled) in [(r#"{"enabled": true}"#, true), ("", false), ("{bad", true)] {
        let answer = fixture.post("/swarm/bust-respawn", body).await;
        assert_eq!(answer, (200, json!({"bust_respawn": enabled})));
    }
}

#[tokio::test]
async fn the_desired_size_is_validated() {
    let fixture = Fixture::new();
    for (body, count) in [
        (r#"{"count": 3}"#, 3),
        (r#"{"count": 2.9}"#, 2),
        (r#"{"desired_agents": 0}"#, 0),
        ("", 0),
        (r#"{"count": 200}"#, 200),
    ] {
        let answer = fixture.post("/swarm/desired", body).await;
        assert_eq!(answer, (200, json!({"desired_agents": count})), "{body}");
    }
    for (body, error) in [
        ("{bad", "count must be an integer"),
        (r#"{"count": "x"}"#, "count must be an integer"),
        (r#"{"count": null}"#, "count must be an integer"),
        (r#"{"count": -1}"#, "count must be >= 0"),
        (r#"{"count": 201}"#, "count must be <= max agents (200)"),
        (r#"{"count": 1e300}"#, "count must be <= max agents (200)"),
    ] {
        let answer = fixture.post("/swarm/desired", body).await;
        assert_eq!(answer, (400, json!({"error": error})), "{body}");
    }
    assert_eq!(fixture.swarm_status().desired_agents, 200);
}

#[tokio::test]
async fn an_oversized_body_is_refused() {
    let fixture = Fixture::new();
    let body = " ".repeat(MAX_BODY_BYTES + 1);
    let refused = (413, json!({"detail": "request body too large"}));
    for path in [
        "/swarm/desired",
        "/swarm/spawn-batch",
        "/agent/a/register",
        "/agent/a/status",
    ] {
        assert_eq!(fixture.post(path, &body).await, refused, "{path}");
    }
}
