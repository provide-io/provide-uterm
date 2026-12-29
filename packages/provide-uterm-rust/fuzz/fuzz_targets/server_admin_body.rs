// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any body and query sent to the administration routes by an admin: every one
//! gets an answer, never a 5xx, and no key is listed with its secret.

#![no_main]

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode, Uri};
use axum::Router;
use libfuzzer_sys::fuzz_target;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{
    MemoryRegistry, ServerBuilder, ServerCore, WebhookOptions, WebhookRegistry,
};
use provide_uterm::serverauth::{
    AuthError, AuthRequest, Egress, IdentityProvider, Principal, Resolver, Role,
};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectorTypes, SessionDefinition, UtermServerConfig,
};
use provide_uterm::tunnel::MemStore;
use serde_json::json;
use tokio::runtime::{Builder, Runtime};
use tower::ServiceExt as _;

/// Everyone is the same admin.
struct Admin;

#[async_trait]
impl IdentityProvider for Admin {
    async fn authenticate(&self, _: &AuthRequest) -> Result<Option<Principal>, AuthError> {
        Ok(Some(Principal::new("root", [Role::Admin])))
    }
}

/// No name is known, so nothing is ever asked of a real name server.
struct Nowhere;

#[async_trait]
impl Resolver for Nowhere {
    async fn resolve(&self, _: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
        Ok(Vec::new())
    }
}

fn server() -> &'static (Runtime, Router) {
    static SERVER: OnceLock<(Runtime, Router)> = OnceLock::new();
    SERVER.get_or_init(|| {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let entered = runtime.enter();
        let mut config = UtermServerConfig::default();
        config.auth.api_keys_enabled = true;
        let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
        let options = WebhookOptions {
            egress: Egress::direct(Arc::new(Nowhere)),
            ..WebhookOptions::for_server(&config, &core, Arc::new(MemStore::new()))
        };
        let webhooks = Arc::new(WebhookRegistry::new(core.hub.clone(), options));
        let registry = Arc::new(MemoryRegistry::new());
        let session = json!({"session_id": "demo", "connector_type": "shell"});
        let known = ConnectorTypes::default();
        let session = SessionDefinition::from_value(&ConfigValue::from(&session), &known);
        registry.insert(session.unwrap());
        let server = ServerBuilder::new(config, core, registry)
            .identity(Arc::new(Admin))
            .webhooks(webhooks)
            .test_mode(false)
            .build();
        let router = server.handler();
        drop(entered);
        (runtime, router)
    })
}

const TARGETS: [(&str, &str); 7] = [
    ("POST", "/api/keys"),
    ("DELETE", "/api/keys/"),
    ("POST", "/api/approvals/"),
    ("POST", "/api/sessions/demo/webhooks"),
    ("DELETE", "/api/sessions/demo/webhooks/"),
    ("POST", "/api/sessions/demo/viewers/revoke"),
    ("GET", "/api/sessions/demo/recording/entries?"),
];

fuzz_target!(|input: (u8, &str, &[u8])| {
    let (target, rest, body) = input;
    let (method, path) = TARGETS[usize::from(target) % TARGETS.len()];
    let open = path.ends_with(['/', '?']);
    let path = format!("{path}{}", if open { rest } else { "" });
    let Ok(uri) = path.parse::<Uri>() else {
        return;
    };
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_vec()));
    let Ok(request) = request else {
        return;
    };
    let (runtime, router) = server();
    let response = runtime.block_on(router.clone().oneshot(request)).unwrap();
    let status = response.status();
    assert!(!status.is_server_error(), "{method} {path}: {status}");
    if method != "POST" || path != "/api/keys" || status != StatusCode::OK {
        return;
    }
    let listed = Request::get("/api/keys").body(Body::empty()).unwrap();
    let listed = runtime.block_on(async {
        let made = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        let made: serde_json::Value = serde_json::from_slice(&made.unwrap()).unwrap();
        let listed = router.clone().oneshot(listed).await.unwrap();
        let listed = axum::body::to_bytes(listed.into_body(), usize::MAX).await;
        let listed = String::from_utf8(listed.unwrap().to_vec()).unwrap();
        (listed, made["key"].as_str().unwrap().to_owned())
    });
    assert!(!listed.0.contains(&listed.1));
});
