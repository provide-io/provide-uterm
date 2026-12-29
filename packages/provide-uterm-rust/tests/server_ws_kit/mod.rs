// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Workers and browsers on real sockets, for the tests of the terminal routes.
//! Include it beside `server_support`.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt as _, StreamExt as _};
use provide_uterm::controlchannel::Chunk;
use provide_uterm::hub::{
    new_real_clock, InMemoryResumeStore, ManualClock, OutputPolicyGate, PolicyAction,
    PolicyContext, PolicyDecision, PolicyGate, PolicyGateError, Role, SharedClock, TermHub,
    TermHubConfig,
};
use provide_uterm::redaction::RedactionRule;
use provide_uterm::server::{
    encode_message, FrameReader, MemoryRegistry, ServerBuilder, ServerCore,
};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::UtermServerConfig;
use serde_json::{json, Map, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use super::server_support::{object, session, within, TestServer, WORKER_TOKEN};

pub type Object = Map<String, Value>;

/// What no viewer may read under [`Censor`].
pub const SECRET: &str = "hunter2-of-the-test";
pub const HIDDEN: &str = "[HIDDEN]";

/// Hides [`SECRET`] from everybody but admins.
pub struct Censor;

#[async_trait]
impl OutputPolicyGate for Censor {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let principal = context.metadata.get("principal");
        let is_admin = context.role == Some(Role::Admin)
            || principal.is_some_and(|p| p["roles"] == json!(["admin"]));
        Ok(if is_admin {
            Vec::new()
        } else {
            vec![RedactionRule::new(SECRET, HIDDEN)]
        })
    }
}

/// Holds what contains `rm`, refuses what contains `halt`.
pub struct Guard;

#[async_trait]
impl PolicyGate for Guard {
    async fn intercept_input(
        &self,
        data: &str,
        _: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        let action = if data.contains("rm") {
            PolicyAction::Hold
        } else if data.contains("halt") {
            PolicyAction::Deny
        } else {
            PolicyAction::Allow
        };
        let mut decision = PolicyDecision::new(action);
        decision.request_id = (action == PolicyAction::Hold).then(|| "req-1".to_owned());
        Ok(decision)
    }
}

/// How the hub under a server differs from the usual.
pub struct Setup {
    pub config: UtermServerConfig,
    pub clock: SharedClock,
    pub hub: Box<dyn FnOnce(&mut TermHubConfig) + Send>,
    pub build: Box<dyn FnOnce(ServerBuilder) -> ServerBuilder + Send>,
}

impl Setup {
    /// Resuming on, limits out of the way.
    pub fn new() -> Self {
        let mut config = super::server_support::config();
        config.browser_rate_limit_per_sec = 1000.0;
        config.rest_acquire_rate_limit_per_sec = 1000.0;
        config.rest_send_rate_limit_per_sec = 1000.0;
        Self {
            config,
            clock: new_real_clock(),
            hub: Box::new(|_| {}),
            build: Box::new(|builder| builder),
        }
    }

    pub fn hub(mut self, hub: impl FnOnce(&mut TermHubConfig) + Send + 'static) -> Self {
        self.hub = Box::new(hub);
        self
    }

    pub fn build(
        mut self,
        build: impl FnOnce(ServerBuilder) -> ServerBuilder + Send + 'static,
    ) -> Self {
        self.build = Box::new(build);
        self
    }

    pub fn config(mut self, change: impl FnOnce(&mut UtermServerConfig)) -> Self {
        change(&mut self.config);
        self
    }

    /// Time stands still unless told otherwise.
    pub fn manual_clock(mut self) -> (Self, Arc<ManualClock>) {
        let now = new_real_clock().wall();
        let clock = Arc::new(ManualClock::new(now));
        clock.set_step(0.0);
        self.clock = Arc::<ManualClock>::clone(&clock);
        (self, clock)
    }

    /// Starts a server with the public session `s`, owned by `alice` and
    /// created long ago.
    pub async fn start(self) -> TestServer {
        let Self {
            mut config,
            clock,
            hub,
            build,
        } = self;
        validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
        let store = Arc::new(InMemoryResumeStore::new(Arc::clone(&clock)));
        let core = ServerCore::new(&config, clock, |settings| {
            settings.resume_store = Some(store);
            settings.browser_control_rate_limit_per_sec = 1000.0;
            hub(settings);
        });
        let registry = Arc::new(MemoryRegistry::new());
        let mut public = session("s", Some("alice"), "public");
        public.presence = true;
        public.created_at = "2020-01-01T00:00:00Z".parse().unwrap();
        registry.insert(public);
        for session in &config.sessions {
            registry.insert(session.clone());
        }
        let sessions = Arc::<MemoryRegistry>::clone(&registry);
        let builder = ServerBuilder::new(config, core.unwrap(), sessions).test_mode(false);
        TestServer::run(build(builder).build(), registry).await
    }
}

/// A peer of the server: a worker or a browser.
pub struct Peer {
    pub socket: WebSocketStream<TcpStream>,
    frames: FrameReader,
    ready: std::collections::VecDeque<Object>,
}

impl Peer {
    pub fn new(socket: WebSocketStream<TcpStream>) -> Self {
        Self {
            socket,
            frames: FrameReader::new(8 * 1024 * 1024),
            ready: std::collections::VecDeque::new(),
        }
    }

    /// The next frame; terminal data counts as `term`. `Err` is how the
    /// connection ended.
    pub async fn try_next(&mut self) -> Result<Object, Option<(u16, String)>> {
        loop {
            if let Some(frame) = self.ready.pop_front() {
                return Ok(frame);
            }
            match within(self.socket.next()).await {
                Some(Ok(Message::Text(text))) => {
                    for chunk in self.frames.read(&text).unwrap() {
                        self.ready.push_back(match chunk {
                            Chunk::Data(data) => object(json!({"type": "term", "data": data})),
                            Chunk::Control(frame) | Chunk::Garbled(frame) => frame,
                        });
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    // The answer to it leaves with the next read.
                    while let Some(Ok(_)) = within(self.socket.next()).await {}
                    return Err(frame.map(|f| (f.code.into(), f.reason.to_string())));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Err(None),
            }
        }
    }

    pub async fn next(&mut self) -> Object {
        self.try_next().await.unwrap()
    }

    /// Skips to the next frame of `kind`.
    pub async fn until(&mut self, kind: &str) -> Object {
        self.until_any(&[kind]).await
    }

    /// Skips to the next frame of one of `kinds`.
    pub async fn until_any(&mut self, kinds: &[&str]) -> Object {
        loop {
            let frame = self.next().await;
            if kinds.iter().any(|kind| frame["type"] == *kind) {
                return frame;
            }
        }
    }

    /// Skips to the next error and gives its text.
    pub async fn error(&mut self) -> String {
        self.until("error").await["message"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Skips to a control frame to the worker with `action`.
    pub async fn action(&mut self, action: &str) -> Object {
        loop {
            let frame = self.until("control").await;
            if frame["action"] == action {
                return frame;
            }
        }
    }

    /// How the connection ends, skipping what still comes.
    pub async fn end(&mut self) -> Option<(u16, String)> {
        loop {
            if let Err(end) = self.try_next().await {
                return end;
            }
        }
    }

    pub async fn send(&mut self, frame: Value) {
        self.raw(&encode_message(&object(frame))).await;
    }

    pub async fn raw(&mut self, text: &str) {
        self.socket.send(Message::Text(text.into())).await.unwrap();
    }

    /// Hears everything the server sent before this call, and nothing later:
    /// a pong comes after it all.
    pub async fn heard(&mut self) -> Vec<Object> {
        self.send(json!({"type": "ping"})).await;
        let mut heard = Vec::new();
        loop {
            let frame = self.next().await;
            if frame["type"] == "pong" {
                return heard;
            }
            heard.push(frame);
        }
    }

    pub async fn close(mut self) {
        let _ = self.socket.close(None).await;
        let _ = self.end().await;
    }
}

/// Connects a worker to `id` and waits until it is asked for its screen, which
/// is the last step of its registration.
pub async fn worker(server: &TestServer, id: &str) -> Peer {
    let path = format!("/ws/worker/{id}/term");
    let mut worker = Peer::new(server.websocket(&path, WORKER_TOKEN).await.unwrap());
    worker.until("snapshot_req").await;
    worker
}

/// Connects a browser to `id` and reads its greeting, up to the roster.
pub async fn browser(server: &TestServer, id: &str, token: &str) -> (Peer, Object) {
    let path = format!("/ws/browser/{id}/term");
    let mut browser = Peer::new(server.websocket(&path, token).await.unwrap());
    let hello = browser.next().await;
    assert_eq!(hello["type"], "hello");
    let state = browser.next().await;
    assert_eq!(state["type"], "hijack_state");
    if hello.get("presence_enabled") == Some(&json!(true)) {
        let roster = browser.next().await;
        assert_eq!(roster["type"], "presence_sync");
    }
    (browser, hello)
}

pub fn hub(server: &TestServer) -> TermHub {
    server.server.state().hub.clone()
}

/// Waits until `check` holds.
pub async fn eventually(what: &str, check: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert!(waited.await.is_ok(), "timed out waiting for {what}");
}

/// The types of the events of `id` since `after`.
pub fn events(server: &TestServer, id: &str) -> Vec<(String, Value)> {
    let events = hub(server).get_recent_events(id, 500);
    events
        .iter()
        .map(|event| {
            let kind = event["type"].as_str().unwrap().to_owned();
            (kind, event["data"].clone())
        })
        .collect()
}

pub fn metric(server: &TestServer, name: &str) -> u64 {
    server.server.state().metrics.get(name)
}
