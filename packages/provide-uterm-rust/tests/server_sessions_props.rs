// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any query and body to any route of the session and page groups: always an
//! answer, never a 5xx, and a bad body never gets past its check.

#![cfg(test)]

mod server_support;

use std::sync::{Arc, Mutex, OnceLock};

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use proptest::prelude::*;
use provide_uterm::server::MemoryRegistry;
use provide_uterm::serverconfig::FileProfileStore;
use serde_json::{json, Value};
use server_support::{builder, config, session, token};
use tempfile::TempDir;
use tokio::runtime::{Builder, Runtime};
use tower::ServiceExt as _;

struct Fixture {
    runtime: Runtime,
    router: Router,
    registry: Arc<MemoryRegistry>,
    admin: String,
    _root: TempDir,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let registry = Arc::new(MemoryRegistry::new());
        let root = TempDir::new().unwrap();
        let clock = provide_uterm::hub::new_real_clock();
        let profiles = FileProfileStore::new(root.path().join("profiles"), clock);
        let mut config = config();
        config.fanout_allow_unknown_members = true;
        let server = builder(config, &registry)
            .profiles(Arc::new(profiles))
            .build();
        server.state().mark_ready();
        Fixture {
            router: server.handler(),
            runtime,
            registry,
            admin: token("root", "admin", json!({})),
            _root: root,
        }
    })
}

fn call(method: &str, target: &str, body: Vec<u8>) -> (StatusCode, Value) {
    // One call at a time: the tests of this file share the registry, and one
    // of them deletes sessions in bulk. Without this, `s1` could be gone
    // between being put back here and the request that expects it.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = fixture();
    fixture.registry.insert(session("s1", None, "public"));
    let request = Request::builder()
        .method(method)
        .uri(target)
        .header("authorization", format!("Bearer {}", fixture.admin))
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    fixture.runtime.block_on(async {
        let response = fixture.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        if response.headers()["content-type"] != "application/json" {
            return (status, Value::Null);
        }
        let body = to_bytes(response.into_body(), 1 << 24).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    })
}

/// The routes that take a body.
const BODIES: [(&str, &str); 11] = [
    ("POST", "/api/sessions"),
    ("PATCH", "/api/sessions/s1"),
    ("DELETE", "/api/sessions"),
    ("POST", "/api/sessions/s1/mode"),
    ("POST", "/api/sessions/s1/annotate"),
    ("POST", "/api/profiles"),
    ("PUT", "/api/profiles/p1"),
    ("POST", "/api/profiles/p1/connect"),
    ("PATCH", "/api/previous-sessions/s1"),
    ("POST", "/api/fanout/groups"),
    ("POST", "/api/fanout/groups/g1/send"),
];

/// The fields those bodies have, to get past the first check.
const FIELDS: [&str; 24] = [
    "session_id",
    "owner",
    "visibility",
    "input_mode",
    "label",
    "severity",
    "description",
    "filter",
    "state",
    "older_than_s",
    "name",
    "connector_type",
    "connector_config",
    "host",
    "port",
    "tags",
    "recording_enabled",
    "password",
    "worker_ids",
    "mode",
    "error_pattern",
    "quiesce_ms",
    "divergence_threshold",
    "display_name",
];

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        ".{0,20}".prop_map(Value::from),
        prop::sample::select(vec!["s1", "open", "shell", "public", "(", "nan", "7", ""])
            .prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 6, |inner| {
        let name = prop::sample::select(FIELDS.to_vec());
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(name.prop_map(str::to_owned), inner, 0..6)
                .prop_map(|fields| fields.into_iter().collect()),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_json_is_answered(route in prop::sample::select(BODIES.to_vec()), body in json_value()) {
        let (method, path) = route;
        let (status, _) = call(method, path, body.to_string().into_bytes());
        prop_assert!(!status.is_server_error(), "{method} {path} {body}: {status}");
        if !body.is_object() && !path.contains("p1") && !path.contains("g1") {
            prop_assert!(status.is_client_error(), "{method} {path} {body}: {status}");
        }
    }

    #[test]
    fn any_bytes_are_answered(
        route in prop::sample::select(BODIES.to_vec()),
        body in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        let (method, path) = route;
        let (status, _) = call(method, path, body);
        prop_assert!(!status.is_server_error(), "{method} {path}: {status}");
    }

    #[test]
    fn numbers_are_held_to_their_bounds(limit in any::<i64>(), timeout in any::<i64>()) {
        for (path, name, value, range) in [
            ("/api/sessions", "limit", limit, 1..=200),
            ("/api/sessions", "offset", limit, 0..=i64::MAX),
            ("/api/sessions/s1/events", "limit", limit, 1..=500),
            ("/api/sessions/s1/events/watch", "max_events", limit, 1..=200),
            ("/api/sessions/s1/events/watch", "timeout_ms", timeout, 100..=30_000),
        ] {
            // Values near the bounds are the interesting ones.
            for value in [value, value % 40_000, value % 300] {
                let (status, _) = call("GET", &format!("{path}?{name}={value}"), Vec::new());
                let expected = if range.contains(&value) { 200 } else { 422 };
                prop_assert_eq!(status.as_u16(), expected, "{} {}={}", path, name, value);
            }
        }
    }

    #[test]
    fn any_pattern_is_taken_or_refused(pattern in ".{0,220}") {
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("pattern", &pattern)
            .append_pair("event_types", &pattern)
            .finish();
        let target = format!("/api/sessions/s1/events/watch?{query}");
        let (status, _) = call("GET", &target, Vec::new());
        prop_assert!(matches!(status.as_u16(), 200 | 422), "{pattern:?}: {status}");
        if pattern.chars().count() > 200 {
            prop_assert_eq!(status.as_u16(), 422);
        }
    }

    #[test]
    fn any_listing_query_is_answered(name in "[a-z]{1,8}", value in ".{0,40}") {
        for name in ["q", "tag", "sort", "order", "state", "visibility", &name] {
            let query: String = url::form_urlencoded::Serializer::new(String::new())
                .append_pair(name, &value)
                .finish();
            let (status, body) = call("GET", &format!("/api/sessions?{query}"), Vec::new());
            if !matches!(name, "limit" | "offset") {
                prop_assert!(status == StatusCode::OK && body.is_array(), "{query}");
            }
        }
    }
}
