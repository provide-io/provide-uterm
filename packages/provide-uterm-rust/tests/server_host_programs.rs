// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who says what runs on the server's own machine: an admin of the whole
//! server, at every door, and nobody else (the reference's corpus
//! `hostprograms`).

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_support;

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{
    validate_startup, AuthorizationProvider, AuthorizationService, Capability, DevIdpOptions,
    Principal, Role,
};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectionProfile, ConnectorTypes, FileProfileStore, SessionDefinition,
    HOST_CONNECTOR_TYPES,
};
use provide_uterm::tunnel::{hash_token, MemStore, Store as _, TokenRecord};
use serde_json::{json, Value};
use server_support::{config, golden, token, TestServer};
use tempfile::TempDir;

const LINK: &str = "the-control-link";
const REFUSED: &str = "only an admin of the server may run programs on it";

/// A policy engine to which everybody may do everything.
struct Yes;

#[async_trait]
impl AuthorizationProvider for Yes {
    async fn capabilities_for(&self, _: &Principal) -> BTreeSet<Capability> {
        BTreeSet::new()
    }
    async fn has_capability(&self, _: &Principal, _: Capability) -> bool {
        true
    }
    async fn is_admin(&self, _: &Principal) -> bool {
        true
    }
    async fn is_owner(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_read_session(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_read_recording(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_create_session(&self, _: &Principal) -> bool {
        true
    }
    async fn can_mutate_session(
        &self,
        _: &Principal,
        _: &SessionDefinition,
        _: Capability,
    ) -> bool {
        true
    }
    async fn can_read_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        true
    }
    async fn can_mutate_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        true
    }
    async fn resolve_browser_role(&self, _: &Principal, _: &SessionDefinition) -> Role {
        Role::Admin
    }
}

/// A server with alice's session of `kind`, and where it keeps profiles.
async fn serve(corpus: &Value, kind: &str, engine: bool) -> (TestServer, TempDir) {
    let mut config = config();
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let mut core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    if engine {
        core.authz = Arc::new(AuthorizationService::new(Arc::new(Yes)));
    }
    let id = format!("their-{kind}");
    let theirs = json!({
        "session_id": id, "connector_type": kind, "connector_config": corpus["configs"][kind],
        "auto_start": false, "owner": "alice", "tenant_id": "acme", "visibility": "public",
    });
    let known = ConnectorTypes::default();
    let theirs = SessionDefinition::from_value(&ConfigValue::from(&theirs), &known).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    registry.insert(theirs);
    let tunnels = Arc::new(MemStore::new());
    let shared = TokenRecord {
        control_token_hash: hash_token(LINK),
        tunnel_type: "terminal".to_owned(),
        expires_at: f64::MAX,
        ..TokenRecord::default()
    };
    tunnels.put_token(&id, shared);
    let home = tempfile::tempdir().unwrap();
    let profiles = FileProfileStore::new(home.path(), new_real_clock());
    let sessions = Arc::<MemoryRegistry>::clone(&registry);
    let server = ServerBuilder::new(config, core, sessions)
        .profiles(Arc::new(profiles))
        .tunnels(tunnels)
        .test_mode(false)
        .build();
    (TestServer::run(server, registry).await, home)
}

/// `value` with what stands for the kind and for its configuration filled in.
fn filled(value: &Value, kind: &str, config: &Value) -> Value {
    match value {
        Value::String(text) if text == "{config}" => config.clone(),
        Value::String(text) => text.replace("{kind}", kind).into(),
        Value::Object(fields) => {
            let fields = fields.iter();
            let fields = fields.map(|(key, one)| (key.clone(), filled(one, kind, config)));
            Value::Object(fields.collect())
        }
        other => other.clone(),
    }
}

/// The headers that `person` comes with.
fn headers(person: &Value, id: &str) -> Vec<(&'static str, String)> {
    let mut headers = vec![("Content-Type", "application/json".to_owned())];
    if person["link"] == true {
        headers.push(("Cookie", format!("uterm_tunnel_{id}={LINK}")));
    }
    if let Some(claims) = person["claims"].as_object() {
        let mut more = claims.clone();
        if let Some(scope) = more.get_mut("admin_session_scope") {
            *scope = id.into();
        }
        let of = |value: &Value| value.as_str().unwrap().to_owned();
        let (subject, role) = (of(&claims["sub"]), of(&claims["roles"][0]));
        let bearer = format!("Bearer {}", token(&subject, &role, more.into()));
        headers.push(("Authorization", bearer));
    }
    headers
}

async fn replay(answers: &str, engine: bool) {
    let corpus = golden("hostprograms");
    let people = corpus["people"].as_object().unwrap();
    let doors = corpus["doors"].as_array().unwrap();
    assert_eq!((people.len(), doors.len()), (10, 18));
    let mut wrong = Vec::new();
    for kind in corpus["kinds"].as_array().unwrap() {
        let kind = kind.as_str().unwrap();
        for (name, person) in people {
            let (server, _home) = serve(&corpus, kind, engine).await;
            let headers = headers(person, &format!("their-{kind}"));
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(key, value)| (*key, value.as_str()))
                .collect();
            for door in doors {
                let method = door["method"].as_str().unwrap();
                let path = door["path"].as_str().unwrap().replace("{kind}", kind);
                let body = filled(&door["body"], kind, &corpus["configs"][kind]);
                let text = if body.is_null() {
                    String::new()
                } else {
                    body.to_string()
                };
                let reply = server.raw(method, &path, &headers, &text).await;
                let mut answer = json!({"status": reply.status});
                if matches!(reply.status, 401 | 403) {
                    answer["detail"] = reply.json()["detail"].clone();
                }
                let want = &door[answers][kind][name];
                if answer != *want {
                    wrong.push(format!(
                        "{method} {path} {body} by {name}: {answer} not {want}"
                    ));
                }
            }
            server.stop().await;
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

#[tokio::test]
async fn only_an_admin_of_the_server_says_what_runs() {
    replay("answers", false).await;
}

#[tokio::test]
async fn no_policy_engine_widens_that() {
    replay("engine_says_yes", true).await;
}

/// Nothing else of a request is looked at first, and nothing is made.
#[tokio::test]
async fn whoever_is_refused_is_refused_first() {
    let corpus = golden("hostprograms");
    assert_eq!(corpus["host_types"], json!(HOST_CONNECTOR_TYPES));
    for kind in HOST_CONNECTOR_TYPES {
        let (server, _home) = serve(&corpus, kind, false).await;
        let bob = token("alice", "operator", json!({"tenant_id": "acme"}));
        let padded = format!("\t{kind}\n");
        let theirs = format!("/api/sessions/their-{kind}");
        for (method, path, body) in [
            (
                "POST",
                "/api/sessions",
                json!({"connector_type": padded, "tenant_id": 7}),
            ),
            (
                "POST",
                "/api/connect",
                json!({"connector_type": padded, "tenant_id": 7}),
            ),
            (
                "POST",
                "/api/profiles",
                json!({"connector_type": kind, "port": "x", "tenant_id": 7}),
            ),
            (
                "PATCH",
                theirs.as_str(),
                json!({"connector_config": 7, "tenant_id": 7}),
            ),
        ] {
            let reply = server.send(method, path, &bob, Some(&body)).await;
            assert_eq!(reply.status, 403, "{method} {path}: {}", reply.body);
            assert_eq!(reply.json()["detail"], REFUSED, "{method} {path}");
        }
        let left = server.get("/api/sessions", &server.tokens.admin).await;
        assert_eq!(left.json().as_array().unwrap().len(), 1);
        server.stop().await;
    }
}
