// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the tests of the session and page routes share beyond
//! `server_support`.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, BodyDataStream};
use axum::http::{Request, StatusCode};
use futures_util::StreamExt as _;
use provide_uterm::hub::{
    new_real_clock, Event, OutputPolicyGate, PolicyContext, PolicyGateError, Role, SocketError,
    TermHubConfig, TunnelSender, WorkerConn, WorkerSocket,
};
use provide_uterm::redaction::RedactionRule;
use provide_uterm::server::{MemoryRegistry, Server, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{
    AuthorizationProvider, Capability, LocalAuthorizationProvider, Principal, Role as AuthRole,
};
use provide_uterm::serverconfig::{ConnectionProfile, SessionDefinition, UtermServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt as _;

use super::server_support::{within, Reply, TestServer};

/// A worker that takes whatever it is sent.
pub struct QuietWorker;

#[async_trait]
impl WorkerSocket for QuietWorker {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }

    async fn close(&self, _: u16, _: &str) -> Result<(), SocketError> {
        Ok(())
    }

    fn tunnel(&self) -> Option<&dyn TunnelSender> {
        None
    }
}

/// Connects a worker, so that the hub keeps the session's events.
pub async fn connect_worker(server: &Server, session_id: &str) -> WorkerConn {
    let worker = WorkerConn::new(QuietWorker);
    let hub = &server.state().hub;
    hub.register_worker(session_id, &worker, false)
        .await
        .unwrap();
    worker
}

/// Hides `secret` from viewers, or fails.
pub struct SecretGate {
    pub fail: bool,
}

#[async_trait]
impl OutputPolicyGate for SecretGate {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        if self.fail {
            return Err(PolicyGateError("policy service down".to_owned()));
        }
        if context.role != Some(Role::Viewer) {
            return Ok(Vec::new());
        }
        Ok(vec![RedactionRule {
            pattern: "secret".to_owned(),
            replacement: "[REDACTED]".to_owned(),
        }])
    }
}

/// The built-in rules, except that nobody may read the session `secret`.
pub struct HidesSecret;

const LOCAL: LocalAuthorizationProvider = LocalAuthorizationProvider;

#[async_trait]
impl AuthorizationProvider for HidesSecret {
    async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability> {
        LOCAL.capabilities_for(principal).await
    }

    async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool {
        LOCAL.has_capability(principal, capability).await
    }

    async fn is_admin(&self, principal: &Principal) -> bool {
        LOCAL.is_admin(principal).await
    }

    async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        LOCAL.is_owner(principal, session).await
    }

    async fn can_read_session(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        session.session_id != "secret" && LOCAL.can_read_session(principal, session).await
    }

    async fn can_read_recording(&self, _: &Principal, _: &SessionDefinition) -> bool {
        false
    }

    async fn can_create_session(&self, principal: &Principal) -> bool {
        LOCAL.can_create_session(principal).await
    }

    async fn can_mutate_session(
        &self,
        _: &Principal,
        _: &SessionDefinition,
        _: Capability,
    ) -> bool {
        false
    }

    async fn can_read_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        false
    }

    async fn can_mutate_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        false
    }

    async fn resolve_browser_role(&self, _: &Principal, _: &SessionDefinition) -> AuthRole {
        AuthRole::Viewer
    }
}

/// A builder with a say in the hub and what goes with it.
pub fn builder_with(
    config: UtermServerConfig,
    registry: &Arc<MemoryRegistry>,
    hub: impl FnOnce(&mut TermHubConfig),
    core: impl FnOnce(&mut ServerCore),
) -> ServerBuilder {
    let mut built = ServerCore::new(&config, new_real_clock(), hub).unwrap();
    core(&mut built);
    let registry = Arc::<MemoryRegistry>::clone(registry);
    ServerBuilder::new(config, built, registry).test_mode(false)
}

/// A server whose hub was customized.
pub async fn start_hub(
    config: UtermServerConfig,
    hub: impl FnOnce(&mut TermHubConfig),
) -> TestServer {
    let registry = Arc::new(MemoryRegistry::new());
    let server = builder_with(config, &registry, hub, |_| {}).build();
    TestServer::run(server, registry).await
}

/// An open event stream, read without a socket in between.
pub struct EventStream {
    body: BodyDataStream,
}

impl EventStream {
    /// Opens a stream, or returns the refusal.
    pub async fn open(server: &Server, path: &str, token: &str) -> Result<Self, (u16, Value)> {
        server.state().mark_ready();
        let request = Request::get(path)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = server.handler().oneshot(request).await.unwrap();
        let status = response.status();
        if status == StatusCode::OK {
            let headers = response.headers();
            assert_eq!(headers["content-type"], "text/event-stream; charset=utf-8");
            assert_eq!(headers["cache-control"], "no-cache");
            assert_eq!(headers["x-accel-buffering"], "no");
            let body = response.into_body().into_data_stream();
            return Ok(Self { body });
        }
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let body = serde_json::from_slice(&body.unwrap()).unwrap();
        Err((status.as_u16(), body))
    }

    /// The next item, or `None` at the end. Heartbeats count.
    pub async fn next(&mut self) -> Option<Value> {
        let item = self.body.next().await?.unwrap();
        let item = std::str::from_utf8(&item).unwrap();
        let item = item.strip_prefix("data: ").unwrap();
        Some(serde_json::from_str(item.strip_suffix("\n\n").unwrap()).unwrap())
    }

    /// [`EventStream::next`], which must come soon.
    pub async fn soon(&mut self) -> Option<Value> {
        within(self.next()).await
    }
}

/// An event's data.
pub fn data(value: Value) -> Event {
    super::server_support::object(value)
}

/// Checks a refusal's status and `detail`.
#[track_caller]
pub fn refused(reply: &Reply, status: u16, detail: &str) {
    let expected = json!({"detail": detail});
    assert_eq!((reply.status, reply.json()), (status, expected));
}
