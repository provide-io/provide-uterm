// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphical targets over HTTP and from the configuration. Ports
//! `routes_graphical_test.go`, `graphical_parse_fields_test.go` and
//! `routes_graphical_persistence_test.go`.

#![cfg(test)]

mod server_support;

use std::sync::Arc;

use proptest::prelude::*;
use provide_uterm::controlplane::{bootstrap, Config};
use provide_uterm::graphical::{
    ControlPlaneRegistry, Definition, InMemoryRegistry, Registry, Scope, PAYLOAD_KEYS,
};
use provide_uterm::server::{
    seed_graphical_targets, GraphicalTargetBody, SeedError, MAX_BODY_BYTES,
};
use provide_uterm::serverconfig::{ConnectorConfig, GraphicalTargetConfig};
use serde_json::{json, Value};
use server_support::{config, golden, object, token, Reply, TestServer};

const TARGETS: &str = "/api/graphical-targets";

fn member(subject: &str, role: &str, tenant: &str) -> String {
    token(subject, role, json!({"tenant_id": tenant}))
}

fn configured(id: &str, tenant: &str, address: &str) -> GraphicalTargetConfig {
    GraphicalTargetConfig {
        target_id: id.to_owned(),
        tenant_id: tenant.to_owned(),
        protocol: "rfb".to_owned(),
        target_address: address.to_owned(),
        ..GraphicalTargetConfig::default()
    }
}

/// A server with one static target of each of two tenants.
async fn start() -> TestServer {
    let registry = InMemoryRegistry::new();
    let seeds = [
        configured("static-acme", "acme", "vm:5900"),
        configured("static-other", "other", "vm:5901"),
    ];
    seed_graphical_targets(&seeds, &registry).unwrap();
    TestServer::start_with(config(), |builder| builder.graphical(Arc::new(registry))).await
}

fn code(reply: &Reply) -> String {
    reply.json()["detail"]["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_target_lives_from_creation_to_deletion() {
    let server = start().await;
    let oper = member("oper1", "operator", "acme");
    let body = json!({
        "display_name": "Console", "protocol": "rfb", "endpoint": "rfb://VM.example:5900",
        "secret": "s3cret-value", "width": "800", "config": {"tls": true}, // pragma: allowlist secret
    });
    let reply = server.send("POST", TARGETS, &oper, Some(&body)).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert!(!reply.body.contains("s3cret"));
    let made = reply.json();
    let id = made["target_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("gt-") && id.len() == 15);
    assert_eq!(made["width"], 800);
    assert_eq!(made["height"], 480);

    let path = format!("{TARGETS}/{id}");
    assert_eq!(server.get(&path, &oper).await.json(), made);
    let listed = server.get(TARGETS, &oper).await;
    assert!(!listed.body.contains("s3cret"));
    let listed = listed.json();
    assert_eq!(listed["total"], 2);
    let ids: Vec<&Value> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["target_id"])
        .collect();
    assert_eq!(ids, [&json!(id), &json!("static-acme")]);

    let secret = "s3cret-value"; // pragma: allowlist secret
    let change = json!({"endpoint": "[2001:db8::1]:5902", "target_id": id, "secret": secret});
    let reply = server.send("PUT", &path, &oper, Some(&change)).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let changed = reply.json();
    assert_eq!(changed["display_name"], "Console");
    // In brackets, and good to be sent back.
    assert_eq!(changed["endpoint"], "[2001:db8::1]:5902");
    let again = json!({"endpoint": changed["endpoint"], "secret": secret});
    let reply = server.send("PUT", &path, &oper, Some(&again)).await;
    assert_eq!(reply.json()["endpoint"], "[2001:db8::1]:5902");

    let reply = server.send("DELETE", &path, &oper, None).await;
    assert_eq!((reply.status, reply.body.as_str()), (204, ""));
    let reply = server.get(&path, &oper).await;
    assert_eq!(
        (reply.status, code(&reply).as_str()),
        (404, "graphical_target_not_found")
    );
}

/// Whoever sends back what they were shown does not remove what is not shown.
#[tokio::test]
async fn an_update_does_not_forget_a_secret() {
    let golden = golden("graphicaltargets");
    let updates = &golden["updates"];
    let cases = updates["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 16);
    let registry = Arc::new(InMemoryRegistry::new());
    let targets = Arc::<InMemoryRegistry>::clone(&registry);
    let server = TestServer::start_with(config(), |builder| builder.graphical(targets)).await;
    let oper = member("oper1", "operator", "acme");
    let with = |fields: &Value| {
        let mut body = updates["target"].clone();
        for (name, value) in fields.as_object().unwrap() {
            body[name.as_str()] = value.clone();
        }
        body
    };
    let scope = Scope::for_tenant("acme").unwrap();
    for case in cases {
        let body = with(&case["created"]);
        let made = server.send("POST", TARGETS, &oper, Some(&body)).await;
        assert_eq!(made.status, 201, "{case}: {}", made.body);
        let id = made.json()["target_id"].as_str().unwrap().to_owned();
        let path = format!("{TARGETS}/{id}");
        let body = with(&case["body"]);
        let reply = server.send("PUT", &path, &oper, Some(&body)).await;
        assert_eq!(reply.status, case["status"], "{case}: {}", reply.body);
        let detail = reply.json().get("detail").cloned();
        assert_eq!(detail.unwrap_or_default(), case["detail"], "{case}");
        let stored = registry.get(&scope, &id).unwrap().unwrap();
        let stored = json!({
            "secret": stored.secret,
            "ca_secret_ref": stored.ca_secret_ref,
            "client_cert_secret_ref": stored.client_cert_secret_ref,
            "client_key_secret_ref": stored.client_key_secret_ref,
        });
        assert_eq!(stored, case["stored"], "{case}");
    }
    server.stop().await;
}

#[tokio::test]
async fn another_tenants_target_is_no_target() {
    let server = start().await;
    let oper = member("oper1", "operator", "acme");
    let admin = member("admin2", "admin", "other");
    let body = json!({"endpoint": "vm:5900"});
    let made = server
        .send("POST", TARGETS, &oper, Some(&body))
        .await
        .json();
    let runtime = made["target_id"].as_str().unwrap().to_owned();
    for id in [
        runtime.as_str(),
        "static-acme",
        "missing",
        "no%20id",
        "a%2Fb",
    ] {
        let path = format!("{TARGETS}/{id}");
        let mut answers = Vec::new();
        for (method, body) in [("GET", None), ("PUT", Some(&body)), ("DELETE", None)] {
            let reply = server.send(method, &path, &admin, body).await;
            assert_eq!(reply.status, 404, "{method} {id}");
            answers.push(reply.body);
        }
        // Word for word what a target that is not there gives.
        let expected = json!({"detail": {
            "code": "graphical_target_not_found", "message": "graphical target not found",
        }});
        for answer in answers {
            assert_eq!(serde_json::from_str::<Value>(&answer).unwrap(), expected);
        }
    }
    let listed = server.get(TARGETS, &admin).await.json();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["target_id"], "static-other");
}

#[tokio::test]
async fn static_targets_stay_as_configured() {
    let server = start().await;
    let oper = member("oper1", "operator", "acme");
    let path = format!("{TARGETS}/static-acme");
    let body = json!({"endpoint": "vm:1"});
    for (method, body) in [("PUT", Some(&body)), ("DELETE", None)] {
        let reply = server.send(method, &path, &oper, body).await;
        assert_eq!(reply.status, 409);
        assert_eq!(code(&reply), "graphical_target_immutable");
    }
}

#[tokio::test]
async fn who_may_do_what() {
    let server = start().await;
    let unscoped = token("oper9", "operator", json!({}));
    let reader = token(
        "oper8",
        "operator",
        json!({"tenant_id": "acme", "scope": "graphical.target.read"}),
    );
    let body = json!({"endpoint": "vm:5900"});
    let path = format!("{TARGETS}/static-acme");
    let requests = [
        ("GET", TARGETS, None),
        ("GET", path.as_str(), None),
        ("POST", TARGETS, Some(&body)),
        ("PUT", path.as_str(), Some(&body)),
        ("DELETE", path.as_str(), None),
    ];
    let acme = |role| member("someone", role, "acme");
    for (caller, statuses) in [
        (String::new(), [401; 5]),
        // Nobody without a tenant has targets, whatever the role.
        (unscoped, [403; 5]),
        (server.tokens.admin.clone(), [403; 5]),
        (reader, [200, 200, 403, 403, 403]),
        (acme("viewer"), [200, 200, 403, 403, 403]),
        (acme("operator"), [200, 200, 201, 409, 409]),
        (acme("admin"), [200, 200, 201, 409, 409]),
        (member("x", "admin", "third"), [200, 404, 201, 404, 404]),
    ] {
        let mut answers = Vec::new();
        for (method, path, body) in requests {
            let reply = server.send(method, path, &caller, body).await;
            if reply.status == 403 {
                let denied = json!({"detail": "graphical target access denied"});
                assert_eq!(reply.json(), denied);
            }
            answers.push(reply.status);
        }
        assert_eq!(answers, statuses, "{caller}");
    }
}

#[tokio::test]
async fn pages_are_bounded() {
    let server = start().await;
    let oper = member("oper1", "operator", "acme");
    let body = json!({"endpoint": "vm:5900"});
    for _ in 0..4 {
        server.send("POST", TARGETS, &oper, Some(&body)).await;
    }
    for (query, items, limit, offset) in [
        ("", 5, 100, 0),
        ("?limit=2", 2, 2, 0),
        ("?limit=%202%20&offset=4", 1, 2, 4),
        ("?limit=&offset=", 5, 100, 0),
        ("?offset=99999999999", 0, 100, 99_999_999_999_u64),
    ] {
        let page = server.get(&format!("{TARGETS}{query}"), &oper).await.json();
        assert_eq!(page["items"].as_array().unwrap().len(), items, "{query}");
        assert_eq!(page["total"], 5);
        assert_eq!(
            (&page["limit"], &page["offset"]),
            (&json!(limit), &json!(offset))
        );
    }
    for (query, message) in [
        ("?limit=0", "limit must be between 1 and 200"),
        ("?limit=201", "limit must be between 1 and 200"),
        ("?limit=x", "limit must be between 1 and 200"),
        ("?offset=-1", "offset must be non-negative"),
        ("?offset=1.5", "offset must be non-negative"),
    ] {
        let reply = server.get(&format!("{TARGETS}{query}"), &oper).await;
        assert_eq!(reply.status, 422, "{query}");
        assert_eq!(reply.json()["detail"]["message"], message);
    }
}

#[tokio::test]
async fn bad_bodies_are_refused() {
    let server = start().await;
    let oper = member("oper1", "operator", "acme");
    let bearer = format!("Bearer {oper}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
    ];
    for (body, code, message) in [
        ("", "graphical_target_invalid", "invalid request body"),
        ("{", "graphical_target_invalid", "invalid request body"),
        ("[]", "graphical_target_invalid", "invalid request body"),
        ("null", "graphical_target_invalid", "invalid request body"),
        (
            r#"{"x":1}"#,
            "graphical_target_invalid",
            "invalid request body",
        ),
        (
            r#"{"endpoint":7}"#,
            "graphical_target_invalid",
            "endpoint must be a string",
        ),
        (
            r#"{"width":true}"#,
            "graphical_target_invalid",
            "width must be an integer",
        ),
        (
            r#"{"height":1.5}"#,
            "graphical_target_invalid",
            "height must be an integer",
        ),
        (
            r#"{"height":"x"}"#,
            "graphical_target_invalid",
            "height must be an integer",
        ),
        (
            r#"{"tenant_id":"other"}"#,
            "tenant_managed",
            "tenant_id is assigned from authenticated identity",
        ),
        (
            r#"{"target_id":"mine"}"#,
            "graphical_target_invalid",
            "target_id is server-assigned and cannot be supplied",
        ),
        (
            r#"{"protocol":"vnc"}"#,
            "graphical_target_invalid",
            "graphical target definition is invalid",
        ),
        (
            r#"{"endpoint":"vm:5900","width":99999999999999999999}"#,
            "graphical_target_invalid",
            "graphical target definition is invalid",
        ),
        (
            r#"{"endpoint":"::1:5900"}"#,
            "graphical_target_invalid",
            "graphical target definition is invalid",
        ),
    ] {
        let reply = server.raw("POST", TARGETS, &headers, body).await;
        assert_eq!(reply.status, 422, "{body}");
        assert_eq!(
            reply.json(),
            json!({"detail": {"code": code, "message": message}}),
            "{body}"
        );
    }
    // Any content type will do, as in the reference, but not any size.
    let huge = format!(r#"{{"secret":"{}"}}"#, "x".repeat(MAX_BODY_BYTES));
    let reply = server.raw("POST", TARGETS, &headers, &huge).await;
    assert_eq!(reply.status, 413);
    let body = json!({"target_id": "another", "endpoint": "vm:1"});
    let path = format!("{TARGETS}/static-acme");
    let reply = server.send("PUT", &path, &oper, Some(&body)).await;
    assert_eq!(
        (reply.status, code(&reply).as_str()),
        (409, "target_id_mismatch")
    );
}

#[tokio::test]
async fn a_closed_registry_is_unavailable() {
    let registry = InMemoryRegistry::new();
    registry.close();
    let customize =
        |builder: provide_uterm::server::ServerBuilder| builder.graphical(Arc::new(registry));
    let server = TestServer::start_with(config(), customize).await;
    let oper = member("oper1", "operator", "acme");
    let body = json!({"endpoint": "vm:5900"});
    let one = format!("{TARGETS}/x");
    for (method, path, body) in [
        ("GET", TARGETS, None),
        ("GET", &one, None),
        ("POST", TARGETS, Some(&body)),
        ("PUT", &one, Some(&body)),
        ("DELETE", &one, None),
    ] {
        let reply = server.send(method, path, &oper, body).await;
        assert_eq!(reply.status, 503, "{method} {path}");
        assert_eq!(code(&reply), "graphical_target_unavailable");
    }
}

fn seeded(target: GraphicalTargetConfig) -> Definition {
    let registry = InMemoryRegistry::new();
    seed_graphical_targets(&[target], &registry).unwrap();
    registry.list(&Scope::system()).unwrap().remove(0)
}

#[test]
fn configured_targets_get_their_defaults() {
    let target = seeded(GraphicalTargetConfig {
        protocol: String::new(),
        vm_name: Some("vm-1".to_owned()),
        width: 0,
        height: 100_000,
        ..configured("", "acme", "rfbs://vm:5900")
    });
    assert!(target.target_id.starts_with("gt-"));
    assert_eq!(target.display_name, target.target_id);
    assert_eq!(target.protocol, "rfb");
    assert_eq!(target.endpoint.as_deref(), Some("vm:5900"));
    assert_eq!((target.width, target.height), (640, 8192));
    assert!(target.is_static && target.is_system);
    assert_eq!(target.config["vm_name"], "vm-1");
    assert_eq!(target.config["tls"], true);

    let mut own = configured("own", "acme", "RFBS://vm:5900");
    own.config = ConnectorConfig(object(json!({"tls": false, "vm_name": "mine"})));
    own.vm_name = Some("other".to_owned());
    let target = seeded(own);
    // What the configuration spells out wins.
    assert_eq!(target.config["tls"], false);
    assert_eq!(target.config["vm_name"], "mine");
}

#[test]
fn configured_targets_that_cannot_be_offered_are_refused() {
    let registry = InMemoryRegistry::new();
    let mut unknown = configured("a", "acme", "vm:1");
    unknown.protocol = "vnc".to_owned();
    let error = seed_graphical_targets(&[unknown.clone()], &registry).unwrap_err();
    let expected = "unsupported graphical target protocol: vnc";
    assert_eq!(error.to_string(), expected);
    let error = seed_graphical_targets(&[configured("b", "acme", " ")], &registry).unwrap_err();
    let expected = "graphical target requires target_address for rfb protocol: b";
    assert_eq!(error.to_string(), expected);
    let twice = [
        configured("c", "acme", "vm:1"),
        configured("c", "acme", "vm:1"),
    ];
    let error = seed_graphical_targets(&twice, &registry).unwrap_err();
    assert!(matches!(error, SeedError::Refused { .. }), "{error}");
    unknown.enabled = false;
    seed_graphical_targets(&[unknown], &registry).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_targets_survive_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("cp.db");
    let open = || async {
        let engine = bootstrap::new(Config::sqlite(database.to_str().unwrap()));
        engine.open().unwrap();
        engine.migrate().unwrap();
        let registry = ControlPlaneRegistry::new(Arc::clone(&engine));
        let seeds = [configured("static-acme", "acme", "vm:5900")];
        seed_graphical_targets(&seeds, &registry).unwrap();
        let customize =
            |builder: provide_uterm::server::ServerBuilder| builder.graphical(Arc::new(registry));
        (engine, TestServer::start_with(config(), customize).await)
    };
    let oper = member("oper1", "operator", "acme");
    let (engine, server) = open().await;
    let body = json!({"endpoint": "[::1]:5900", "display_name": "kept"});
    let made = server.send("POST", TARGETS, &oper, Some(&body)).await;
    assert_eq!(made.status, 201, "{}", made.body);
    let id = made.json()["target_id"].as_str().unwrap().to_owned();
    server.stop().await;
    engine.close().unwrap();

    let (engine, server) = open().await;
    let kept = server.get(&format!("{TARGETS}/{id}"), &oper).await.json();
    assert_eq!(kept["display_name"], "kept");
    assert_eq!(kept["endpoint"], "[::1]:5900");
    assert_eq!(server.get(TARGETS, &oper).await.json()["total"], 2);
    server.stop().await;
    engine.close().unwrap();
}

fn json_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        ".{0,12}".prop_map(Value::from),
        Just(json!({"a": [1]})),
        Just(json!([])),
    ]
}

proptest! {
    #[test]
    fn bodies_are_read_or_refused(
        fields in prop::collection::btree_map(
            prop_oneof![prop::sample::select(PAYLOAD_KEYS.to_vec()).prop_map(str::to_owned), "[a-z]{1,3}"],
            json_value(),
            0..6,
        ),
    ) {
        let body = Value::Object(fields.clone().into_iter().collect());
        match GraphicalTargetBody::read(&body) {
            Ok(read) => {
                prop_assert!(fields.keys().all(|key| PAYLOAD_KEYS.contains(&key.as_str())));
                prop_assert_eq!(read.names_tenant, fields.contains_key("tenant_id"));
                // The tenant is never taken from the client.
                prop_assert_eq!(read.definition.tenant_id, "");
            }
            Err(message) => prop_assert!(message.len() < 64),
        }
    }
}
