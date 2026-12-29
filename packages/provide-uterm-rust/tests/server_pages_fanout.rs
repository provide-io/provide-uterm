// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The fan-out routes against what the reference was recorded to answer, and
//! Go's `routes_fanout*_test.go`.

#![cfg(test)]

mod server_sessions_support;
mod server_support;

use std::sync::Arc;

use provide_uterm::people::identity_in;
use provide_uterm::server::{MemoryRegistry, ServerCore};
use provide_uterm::serverauth::AuthorizationService;
use provide_uterm::serverconfig::UtermServerConfig;
use serde_json::{json, Value};
use server_sessions_support::{builder_with, HidesSecret};
use server_support::{config, golden, token, Reply, TestServer};

const GROUPS: &str = "/api/fanout/groups";
const CREATOR: &str = "operator@example.org";

fn permissive() -> UtermServerConfig {
    let mut config = config();
    config.fanout_allow_unknown_members = true;
    config
}

struct Fans {
    server: TestServer,
    admin: String,
}

impl Fans {
    async fn start(config: UtermServerConfig) -> Self {
        let server = TestServer::start(config).await;
        let admin = token(CREATOR, "admin", json!({}));
        Self { server, admin }
    }

    async fn post(&self, path: &str, body: &Value) -> Reply {
        let path = format!("{GROUPS}{path}");
        self.server
            .send("POST", &path, &self.admin, Some(body))
            .await
    }

    /// Asks for a group with a name and one member, unless `body` has others.
    async fn create(&self, body: &Value) -> Reply {
        let mut whole = json!({"name": "fleet", "worker_ids": ["w1"]});
        let fields = body.as_object().unwrap().clone();
        whole.as_object_mut().unwrap().extend(fields);
        self.post("", &whole).await
    }

    async fn group(&self, body: Value) -> String {
        let reply = self.create(&body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["group_id"].as_str().unwrap().to_owned()
    }
}

/// Checks an answer against a recorded one, whose ids are masked.
#[track_caller]
fn same(reply: &Reply, recorded: &Value) {
    assert_eq!(json!(reply.status), recorded["status"], "{}", reply.body);
    if recorded["body"].is_null() {
        assert_eq!(reply.body, "");
        return;
    }
    let mut body = reply.json();
    let items = match &mut body {
        Value::Array(items) => items.iter_mut().collect(),
        body => vec![body],
    };
    for item in items {
        if let Some(id) = item.get_mut("group_id") {
            *id = json!("<uuid>");
        }
    }
    assert_eq!(body, recorded["body"]);
}

#[tokio::test]
async fn recorded_answers() {
    let golden = golden("fanout_routes");
    let mut fans = Fans::start(config()).await;
    let of_acme = json!({"tenant_id": "acme"});
    fans.admin = token(CREATOR, "admin", of_acme.clone());
    let creator = identity_in(Some("acme"), CREATOR);
    for id in ["w1", "w2"] {
        fans.server.add_session_of("acme", id, None, "public");
    }
    let admin = &fans.admin;
    let full = json!({"name": "prod fleet", "worker_ids": ["w1", "w2"], "mode": "sequential",
        "stop_on_first_error": true, "error_pattern": "ERROR", "quiesce_ms": 100,
        "max_response_ms": 2000, "divergence_threshold": 0.5});
    let controller = &fans.server.server.state().fanout;
    for (name, body) in [("create_defaults", json!({})), ("create_full", full)] {
        let reply = fans.create(&body).await;
        same(&reply, &golden[name]["response"]);
        let id = reply.json()["group_id"].as_str().unwrap().to_owned();
        assert!(id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()));
        let group = controller.get_group(&id, &creator).unwrap();
        let recorded = &golden[name]["group"];
        let made = json!({
            "created_by": group.created_by, "divergence_threshold": group.divergence_threshold,
            "error_pattern": group.error_pattern, "grants": group.grants,
            "max_response_ms": group.max_response_ms, "mode": group.mode, "name": group.name,
            "quiesce_ms": group.quiesce_ms, "stop_on_first_error": group.stop_on_first_error,
            "worker_ids": group.worker_ids,
        });
        assert_eq!(&made, recorded, "{name}");
        if name == "create_defaults" {
            let path = format!("{GROUPS}/{id}");
            let reply = fans.server.send("DELETE", &path, admin, None).await;
            same(&reply, &golden["delete"]);
            assert!(controller.get_group(&id, &creator).is_none());
        } else {
            same(&fans.server.get(GROUPS, admin).await, &golden["list"]);
            let grant = json!({"grantee": "intruder@example.org"});
            let path = format!("/{id}/grants");
            same(&fans.post(&path, &grant).await, &golden["grant"]);
            let intruder = token("intruder@example.org", "admin", of_acme.clone());
            let server = &fans.server;
            let path = format!("{GROUPS}/{id}");
            let reply = server.send("DELETE", &path, &intruder, None).await;
            same(&reply, &golden["not_creator"]["delete"]);
            let path = format!("{path}/grants");
            let reply = server.send("POST", &path, &intruder, Some(&grant)).await;
            same(&reply, &golden["not_creator"]["grant"]);
        }
    }
    let missing = &golden["missing"];
    let reply = fans
        .server
        .send("DELETE", &format!("{GROUPS}/nope"), admin, None)
        .await;
    same(&reply, &missing["delete"]);
    same(&fans.post("/nope/send", &json!({})).await, &missing["send"]);
    same(
        &fans.post("/nope/grants", &json!({})).await,
        &missing["grant"],
    );
    let members = |ids: Value| json!({"worker_ids": ids});
    // The recording's group id stands for the one its own harness adds.
    let mut unknown = golden["create_unknown_session"].clone();
    unknown["body"].as_object_mut().unwrap().remove("group_id");
    same(
        &fans
            .create(&members(json!(["w1", "never-registered"])))
            .await,
        &unknown,
    );
    fans.server.stop().await;
}

#[tokio::test]
async fn a_command_goes_to_every_member() {
    let fans = Fans::start(permissive()).await;
    let id = fans
        .group(json!({"worker_ids": ["w1", "w2"], "quiesce_ms": 20, "max_response_ms": 50}))
        .await;
    let reply = fans
        .post(&format!("/{id}/send"), &json!({"data": "uptime\r"}))
        .await;
    let sent = reply.json();
    let recorded = golden("fanout_routes")["send"]["body"].clone();
    let keys = |value: &Value| -> Vec<String> {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&sent), keys(&recorded));
    assert_eq!(keys(&sent["results"][0]), keys(&recorded["results"][0]));
    assert_eq!(
        (&sent["group_id"], &sent["command"]),
        (&json!(id), &json!("uptime\r"))
    );
    // Neither is connected.
    assert_eq!(sent["failed_sessions"], json!(["w1", "w2"]));
    fans.server.stop().await;
}

/// Before the body is parsed and the group looked up, for all five routes.
#[tokio::test]
async fn only_a_global_admin_gets_past_the_door() {
    let fans = Fans::start(permissive()).await;
    let id = fans.group(json!({"worker_ids": ["w1"]})).await;
    // Being granted a group is not enough.
    fans.post(&format!("/{id}/grants"), &json!({"grantee": "view1"}))
        .await;
    let scoped = token("s", "admin", json!({"admin_session_scope": "w1"}));
    let tokens = &fans.server.tokens;
    for (token, status, detail) in [
        ("", 401, "authentication required"),
        (&tokens.viewer, 403, "global admin role required"),
        (&tokens.operator, 403, "global admin role required"),
        (&scoped, 403, "global admin role required"),
    ] {
        for (method, path) in [
            ("POST", String::new()),
            ("GET", String::new()),
            ("DELETE", format!("/{id}")),
            ("POST", format!("/{id}/send")),
            ("POST", format!("/{id}/grants")),
            ("DELETE", "/gone".to_owned()),
        ] {
            let bearer = format!("Bearer {token}");
            let headers = [
                ("Authorization", bearer.as_str()),
                ("Content-Type", "application/json"),
            ];
            let headers = &headers[usize::from(token.is_empty())..];
            let path = format!("{GROUPS}{path}");
            let reply = fans.server.raw(method, &path, headers, "{not-json").await;
            server_sessions_support::refused(&reply, status, detail);
        }
    }
    fans.server.stop().await;
}

#[tokio::test]
async fn what_a_group_may_not_be() {
    let fans = Fans::start(permissive()).await;
    let many: Vec<String> = (0..60).map(|i| format!("w{i}")).collect();
    for body in [
        json!({"worker_ids": many}),
        json!({"worker_ids": ["w1"], "error_pattern": "(unterminated"}),
    ] {
        let reply = fans.create(&body).await;
        assert_eq!(reply.status, 400, "{}", reply.body);
        assert!(reply.json()["error"].is_string());
    }
    for body in [
        json!({"worker_ids": "w1"}),
        json!({"worker_ids": ["../x"]}),
        json!({"name": 7}),
        json!({"name": "x".repeat(201)}),
        json!({"mode": "random"}),
        json!({"stop_on_first_error": "yes"}),
        json!({"quiesce_ms": -1}),
        json!({"quiesce_ms": "1.5"}),
        json!({"max_response_ms": 1e12}),
        json!({"divergence_threshold": 1.5}),
        json!({"divergence_threshold": "x"}),
    ] {
        let reply = fans.create(&body).await;
        assert_eq!(reply.status, 422, "{body}");
        let answer = reply.json();
        assert!(answer["error"].is_string() || answer["detail"].is_string());
    }
    let id = fans.group(json!({"worker_ids": ["w1"]})).await;
    for (path, body) in [
        ("send", json!([])),
        ("send", json!({"data": 7})),
        ("send", json!({"data": "x", "quiesce_ms": "x"})),
        ("grants", json!({"grantee": ["x"]})),
        ("grants", json!({"grantee": "x".repeat(2000)})),
    ] {
        let reply = fans.post(&format!("/{id}/{path}"), &body).await;
        assert_eq!(reply.status, 422, "{path} {body}");
    }
    fans.server.stop().await;
}

/// A member the caller may not read is refused by name, whatever else the
/// group holds.
#[tokio::test]
async fn an_unreadable_member_is_refused() {
    let registry = Arc::new(MemoryRegistry::new());
    let provider = |core: &mut ServerCore| {
        core.authz = Arc::new(AuthorizationService::new(Arc::new(HidesSecret)));
    };
    let server = builder_with(permissive(), &registry, |_| {}, provider).build();
    let server = TestServer::run(server, registry).await;
    let admin = token(CREATOR, "admin", json!({}));
    let fans = Fans { server, admin };
    for id in ["w1", "secret"] {
        fans.server.add_session(id, None, "public");
    }
    let body = json!({"worker_ids": ["w1", "dormant", "secret"]});
    let recorded = &golden("fanout_routes")["create_forbidden"];
    same(&fans.create(&body).await, recorded);
    fans.server.stop().await;
}
