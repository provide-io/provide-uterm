// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which events a session's webhook gets, for as long as the session is there.

#![cfg(test)]

mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{
    MemoryRegistry, ServerBuilder, ServerCore, WebhookOptions, WebhookRegistry,
};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::tunnel::MemStore;
use serde_json::json;
use server_admin_kit::{status, until, Receiver};
use server_support::{golden, object, TestServer};
use server_ws_kit::{hub, worker, Setup};

const HOOKS: &str = "/api/sessions/s1/webhooks";

async fn start() -> TestServer {
    let mut config = Setup::new().config;
    config.webhooks.allow_loopback_destinations = true;
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    let options = WebhookOptions::for_server(&config, &core, Arc::new(MemStore::new()));
    let webhooks = WebhookRegistry::new(core.hub.clone(), options);
    let registry = Arc::new(MemoryRegistry::new());
    let sessions = Arc::<MemoryRegistry>::clone(&registry);
    let server = ServerBuilder::new(config, core, sessions)
        .webhooks(Arc::new(webhooks))
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    server.add_session("s1", Some("root"), "private");
    server
}

async fn listed(server: &TestServer) -> usize {
    let list = server.get(HOOKS, &server.tokens.admin).await.json();
    list["webhooks"].as_array().unwrap().len()
}

#[tokio::test]
async fn a_webhook_no_event_can_reach_is_refused() {
    let golden = golden("sessionwebhooks");
    let rows = golden["event_types"].as_array().unwrap();
    assert_eq!(rows.len(), 15);
    for row in rows {
        let server = start().await;
        let mut hook = json!({"url": "https://93.184.216.34/hook"});
        if !row["event_types"].is_null() {
            hook["event_types"] = row["event_types"].clone();
        }
        let admin = &server.tokens.admin;
        let reply = server.send("POST", HOOKS, admin, Some(&hook)).await;
        assert_eq!(reply.status, row["status"], "{row}");
        let detail = reply.json().get("detail").cloned();
        assert_eq!(detail.as_ref(), row.get("detail"), "{row}");
        assert_eq!(listed(&server).await, row["listed"], "{row}");
        server.stop().await;
    }
}

#[tokio::test]
async fn a_webhook_goes_on_with_the_sessions_next_worker() {
    let golden = golden("sessionwebhooks");
    let rows = golden["lives"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let mut receiver = Receiver::start(|_| status(200)).await;
        let server = start().await;
        let hub = hub(&server);
        let hook = json!({"url": receiver.url("/"), "event_types": row["event_types"]});
        let admin = &server.tokens.admin;
        let register = || async {
            let reply = server.send("POST", HOOKS, admin, Some(&hook)).await;
            assert_eq!(reply.status, 200, "{}", reply.body);
        };
        let steps = row["steps"].as_array().unwrap();
        if !steps.contains(&json!("register")) {
            register().await;
        }
        let here = || {
            hub.registry()
                .get("s1")
                .is_some_and(|st| st.worker_ws.is_some())
        };
        let mut peer = None;
        for step in steps {
            match step.as_str().unwrap() {
                "register" => register().await,
                "connect" => peer = Some(worker(&server, "s1").await),
                "disconnect" | "disconnect at once" => {
                    drop(peer.take());
                    until(|| !here()).await;
                    if step == "disconnect at once" {
                        peer = Some(worker(&server, "s1").await);
                    }
                }
                "kick" => assert!(hub.disconnect_worker("s1").await.unwrap()),
                "delete" => {
                    let path = "/api/sessions/s1";
                    let reply = server.send("DELETE", path, admin, None).await;
                    assert_eq!(reply.status, 200, "{}", reply.body);
                }
                "wait" => {}
                show => {
                    let screen = show.strip_prefix("show ").unwrap();
                    let data = json!({"screen": screen});
                    hub.append_event("s1", "snapshot", object(data));
                }
            }
        }
        for screen in row["delivered"].as_array().unwrap() {
            let event = loop {
                let event = receiver.next().await.json()["event"].clone();
                if event["type"] == "snapshot" {
                    break event;
                }
            };
            assert_eq!(&event["data"]["screen"], screen, "{name}");
        }
        let webhooks = server.server.state().webhooks.clone().unwrap();
        assert_eq!(!webhooks.list("s1").is_empty(), row["listed"], "{name}");
        drop(peer);
        server.stop().await;
        while let Some(last) = receiver.waiting() {
            assert_ne!(last.json()["event"]["type"], "snapshot", "{name}");
        }
    }
}
