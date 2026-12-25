// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any query and body an admin sends to the session, profile and fan-out
//! routes: every one gets an answer, never a 5xx.

#![no_main]

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, Uri};
use axum::Router;
use libfuzzer_sys::fuzz_target;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{AuthError, AuthRequest, IdentityProvider, Principal, Role};
use provide_uterm::serverconfig::UtermServerConfig;
use provide_uterm::serverconfig::{ConfigValue, ConnectorTypes, SessionDefinition};
use tokio::runtime::{Builder, Runtime};
use tower::ServiceExt as _;

struct Admin;

#[async_trait]
impl IdentityProvider for Admin {
    async fn authenticate(&self, _: &AuthRequest) -> Result<Option<Principal>, AuthError> {
        Ok(Some(Principal::new("root", [Role::Admin])))
    }
}

const ROUTES: [(&str, &str); 14] = [
    ("GET", "/api/sessions"),
    ("POST", "/api/sessions"),
    ("DELETE", "/api/sessions"),
    ("PATCH", "/api/sessions/s1"),
    ("POST", "/api/sessions/s1/mode"),
    ("POST", "/api/sessions/s1/annotate"),
    ("GET", "/api/sessions/s1/events"),
    ("GET", "/api/sessions/s1/events/watch"),
    ("GET", "/api/sessions/s1/events/stream"),
    ("PATCH", "/api/previous-sessions/s1"),
    ("POST", "/api/profiles"),
    ("POST", "/api/fanout/groups"),
    ("POST", "/api/fanout/groups/g1/send"),
    ("POST", "/api/fanout/groups/g1/grants"),
];

struct Server {
    runtime: Runtime,
    router: Router,
    registry: Arc<MemoryRegistry>,
    session: SessionDefinition,
}

fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(|| {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let config = UtermServerConfig::default();
        let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
        let registry = Arc::new(MemoryRegistry::new());
        let session = serde_json::json!({"session_id": "s1"});
        let known = ConnectorTypes::default();
        let session = SessionDefinition::from_value(&ConfigValue::from(&session), &known);
        let sessions = Arc::<MemoryRegistry>::clone(&registry);
        // Without a profile store, so that nothing is written to disk.
        let server = ServerBuilder::new(config, core, sessions)
            .test_mode(false)
            .identity(Arc::new(Admin))
            .build();
        server.state().mark_ready();
        Server {
            runtime,
            router: server.handler(),
            registry,
            session: session.unwrap(),
        }
    })
}

fuzz_target!(|input: (u8, &str, &[u8])| {
    let (route, query, body) = input;
    let (method, path) = ROUTES[usize::from(route) % ROUTES.len()];
    let Ok(uri) = format!("{path}?{query}").parse::<Uri>() else {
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
    let server = server();
    server.registry.insert(server.session.clone());
    let response = server.router.clone().oneshot(request);
    let status = server.runtime.block_on(response).unwrap().status();
    // Without a store the profiles answer 503.
    assert!(
        !status.is_server_error() || path == "/api/profiles",
        "{status}"
    );
});
