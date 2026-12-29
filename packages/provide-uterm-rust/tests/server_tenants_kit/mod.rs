// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! People and sessions of two tenants and of none, and what the reference
//! answers them (its corpus `tenantaccess`). Include it beside
//! `server_support`.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::sync::Arc;

use axum::body::{Body, HttpBody as _};
use axum::http::Request;
use futures_util::StreamExt as _;
use provide_uterm::capturestate::CaptureStateStore;
use provide_uterm::hub::new_real_clock;
use provide_uterm::recording::LocalFileStore;
use provide_uterm::server::{
    MemoryRegistry, ServerBuilder, ServerCore, WebhookOptions, WebhookRegistry,
};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectorTypes, FileProfileStore, SessionDefinition, UtermServerConfig,
};
use provide_uterm::tunnel::{MemStore, Store as _, TokenRecord};
use serde_json::{json, Map, Value};
use tempfile::TempDir;
use tower::ServiceExt as _;

use super::server_support::{config, golden, token, within, TestServer};

/// The id that no session has.
pub const NOWHERE: &str = "nowhere";
pub const STRANGER: &str = "boss of globex";

pub fn corpus() -> Value {
    golden("tenantaccess")
}

pub fn object(value: &Value) -> &Map<String, Value> {
    value.as_object().unwrap()
}

pub fn rows(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

/// The ids of the sessions, in the order of the corpus.
pub fn ids(corpus: &Value) -> Vec<String> {
    let sessions = rows(&corpus["sessions"]).iter();
    let id = |session: &Value| session["session_id"].as_str().unwrap().to_owned();
    sessions.map(id).collect()
}

/// Those who ask at the doors.
pub fn asking(corpus: &Value) -> Vec<String> {
    let people = object(&corpus["people"]).keys();
    people
        .filter(|name| !name.starts_with("ann"))
        .cloned()
        .collect()
}

/// What somebody signs in with.
pub fn bearer(corpus: &Value, name: &str) -> String {
    let who = &corpus["people"][name];
    let text = |key: &str| who[key].as_str().unwrap();
    let claims = json!({"tenant_id": who["tenant"]});
    token(text("subject"), text("role"), claims)
}

pub fn session(document: &Value, more: &Value) -> SessionDefinition {
    let mut document = document.clone();
    let fields = document.as_object_mut().unwrap();
    fields.extend(object(more).clone());
    let known = ConnectorTypes::default();
    SessionDefinition::from_value(&ConfigValue::from(&document), &known).unwrap()
}

/// A server of the reference's settings, and the directory it keeps things in.
pub struct Place {
    pub server: TestServer,
    pub home: TempDir,
}

/// One with the sessions of the corpus.
pub async fn place(corpus: &Value) -> Place {
    place_with(corpus, |_| {}, |builder, _| builder).await
}

/// One without a session.
pub async fn empty(corpus: &Value) -> Place {
    let none = json!({"sessions": [], "people": corpus["people"]});
    place(&none).await
}

pub async fn place_with(
    corpus: &Value,
    change: impl FnOnce(&mut UtermServerConfig),
    build: impl FnOnce(ServerBuilder, &TempDir) -> ServerBuilder,
) -> Place {
    let home = TempDir::new().unwrap();
    let mut settings = config();
    settings.rest_acquire_rate_limit_per_sec = 1000.0;
    change(&mut settings);
    validate_startup(&mut settings, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&settings, new_real_clock(), |_| {}).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    let tunnels = Arc::new(MemStore::new());
    for described in rows(&corpus["sessions"]) {
        let settings = json!({"connector_type": "shell", "auto_start": false,"presence":true});
        let session = session(described, &settings);
        let record = TokenRecord {
            tunnel_type: "terminal".to_owned(),
            expires_at: f64::MAX,
            ..TokenRecord::default()
        };
        tunnels.put_token(&session.session_id, record);
        registry.insert(session);
    }
    let clock = new_real_clock();
    let profiles = FileProfileStore::new(home.path().join("profiles"), Arc::clone(&clock));
    let kept = home.path().join("capture");
    let kept = CaptureStateStore::new(kept, false, 7, 100, clock);
    let options = WebhookOptions::for_server(&settings, &core, tunnels.clone());
    let webhooks = WebhookRegistry::new(core.hub.clone(), options);
    let recordings = LocalFileStore::new(home.path().join("recordings"));
    let sessions = Arc::<MemoryRegistry>::clone(&registry);
    let builder = ServerBuilder::new(settings, core, sessions)
        .test_mode(false)
        .tunnels(tunnels)
        .profiles(Arc::new(profiles))
        .webhooks(Arc::new(webhooks))
        .recording(Arc::new(recordings))
        .capture_state(Arc::new(kept));
    let server = build(builder, &home).build();
    server.state().mark_ready();
    let server = TestServer::run(server, registry).await;
    Place { server, home }
}

/// An answer: its status and its body.
pub type Answer = (u16, String);

impl Place {
    /// What `name` is answered, without a connection of its own. Of an answer
    /// that does not end only the beginning is read.
    pub async fn ask(
        &self,
        corpus: &Value,
        name: &str,
        method: &str,
        path: &str,
        body: &Value,
    ) -> Answer {
        let content = if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {}", bearer(corpus, name)))
            .header("content-type", "application/json")
            .body(content)
            .unwrap();
        let handler = self.server.server.handler();
        let answer = within(handler.oneshot(request)).await.unwrap();
        let status = answer.status().as_u16();
        let endless = answer
            .headers()
            .get("content-type")
            .is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream"));
        let mut text = Vec::new();
        if !(endless && answer.body().size_hint().exact().is_none()) {
            let mut pieces = answer.into_body().into_data_stream();
            while let Some(piece) = within(pieces.next()).await {
                text.extend_from_slice(&piece.unwrap());
            }
        }
        (status, String::from_utf8(text).unwrap())
    }

    /// The JSON of a 200.
    pub async fn read(&self, corpus: &Value, name: &str, path: &str) -> Value {
        let answer = self.ask(corpus, name, "GET", path, &Value::Null).await;
        assert_eq!(answer.0, 200, "{name} {path} {}", answer.1);
        serde_json::from_str(&answer.1).unwrap()
    }
}

/// An answer about `id` that says nothing of which.
pub fn about((status, body): Answer, id: &str) -> Answer {
    (status, body.replace(id, "*"))
}

/// As the corpus has it: refused, the answer for an unknown id, or a status.
pub fn said(answer: &Answer, unknown: &Answer) -> Value {
    if answer == unknown {
        return "not there".into();
    }
    if answer.0 == 403 {
        return "refused".into();
    }
    answer.0.into()
}
