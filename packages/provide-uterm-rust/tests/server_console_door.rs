// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who gets to a console over its socket, and who may attach one: the
//! reference's `vncdoor` corpus.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use provide_uterm::graphical::InMemoryRegistry;
use provide_uterm::hub::{new_real_clock, ManualClock, RestHijackRequest, SharedClock};
use provide_uterm::people::identity_in;
use provide_uterm::server::{seed_graphical_targets, MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{ConnectorConfig, GraphicalTargetConfig, Secret};
use provide_uterm::tunnel::{hash_token, MemStore, Store as _, TokenRecord};
use serde_json::{json, Value};
use server_admin_kit::{signed_by, Receiver};
use server_support::{config, golden, object, session, token, TestServer, WORKER_TOKEN};
use server_ws_kit::Peer;
use tokio::net::TcpListener;

const LEASE: &str = "abc123";
const POLICY_SECRET: &str = "console-policy-secret"; // pragma: allowlist secret

fn target(id: &str, protocol: &str, address: String) -> GraphicalTargetConfig {
    GraphicalTargetConfig {
        target_id: id.to_owned(),
        tenant_id: "acme".to_owned(),
        protocol: protocol.to_owned(),
        target_address: address,
        config: ConnectorConfig(object(json!({"tls": true}))),
        ..GraphicalTargetConfig::default()
    }
}

/// The policy service of `policy`, or none; `error` is one that is not there.
async fn service(policy: &Value) -> Option<Receiver> {
    let answers = policy.as_object()?.clone();
    let service = Receiver::start(move |asked| {
        let action = asked.json()["action"].as_str().unwrap().to_owned();
        let allow = answers.get(&action) == Some(&json!(true));
        signed_by(POLICY_SECRET, 200, json!({"allow": allow}).to_string())
    });
    Some(service.await)
}

/// `[dialled, close, attach]` as the corpus has them.
async fn answer(case: &Value) -> Value {
    // A console that hangs up as soon as somebody comes.
    let console = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = console.local_addr().unwrap().to_string();
    let came = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&came);
    let console = tokio::spawn(async move {
        while console.accept().await.is_ok() {
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });

    let policy = service(&case["policy"]).await;
    let mut config = config();
    if !case["policy"].is_null() {
        let governance = &mut config.governance;
        governance.authz_webhook_secret = Some(Secret::from(POLICY_SECRET));
        governance.authz_webhook_url = Some(if let Some(service) = &policy {
            service.url("/decide")
        } else {
            let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap();
            format!("http://{}/decide", nobody.local_addr().unwrap())
        });
    }
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let clock = Arc::new(ManualClock::new(new_real_clock().wall()));
    let shared: SharedClock = Arc::<ManualClock>::clone(&clock);
    let core = ServerCore::new(&config, shared, |_| {}).unwrap();
    let consoles = InMemoryRegistry::new();
    let targets = [
        target("gt-mem", "memory", String::new()),
        target("console", "rfb", address),
    ];
    seed_graphical_targets(&targets, &consoles).unwrap();
    let tunnels = Arc::new(MemStore::new());
    let record = TokenRecord {
        share_token_hash: hash_token("share"),
        control_token_hash: hash_token("control"),
        expires_at: f64::MAX,
        ..TokenRecord::default()
    };
    tunnels.put_token("s1", record);
    let registry = Arc::new(MemoryRegistry::new());
    let server = ServerBuilder::new(config, core, registry.clone())
        .graphical(Arc::new(consoles))
        .tunnels(tunnels)
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    if case["session"] == true {
        let mut session = session("s1", Some("alice"), "private");
        session.tenant_id = case["session_tenant"].as_str().map(str::to_owned);
        server.registry.insert(session);
    }
    let worker = server.websocket("/ws/worker/s1/term", WORKER_TOKEN).await;
    let _worker = worker.unwrap();
    let hub = &server.server.state().hub;
    while !hub.has_worker_socket("s1") {
        tokio::task::yield_now().await;
    }
    if case["lease"] != "none" {
        let request = RestHijackRequest {
            owner: "page".to_owned(),
            lease_s: 60,
            hijack_id: LEASE.to_owned(),
            acquired_by: case["lease_of"]
                .as_str()
                .map(|name| identity_in(case["lease_tenant"].as_str(), name)),
        };
        hub.try_acquire_rest_hijack("s1", request).await.unwrap();
        if case["lease"] == "expired" {
            clock.set_monotonic(120.0);
        }
    }

    let mut headers = Vec::new();
    if let Some(subject) = case["who"]["subject"].as_str() {
        let mut claims = json!({"tenant_id": "acme"});
        if case["who"]["scopes"] != json!([]) {
            claims["scope"] = case["who"]["scopes"].clone();
        }
        let role = case["who"]["role"].as_str().unwrap();
        let bearer = format!("Bearer {}", token(subject, role, claims));
        headers.push(("authorization", bearer));
    }
    if let Some(link) = case["link"].as_str() {
        headers.push(("cookie", format!("uterm_tunnel_s1={link}")));
    }
    let headers = headers.iter();
    let mut headers: Vec<_> = headers
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let path = format!("/worker/s1/hijack/{LEASE}/gui/vnc?target_id=console");
    let close = match server.websocket_with(&path, &headers).await {
        Ok(socket) => json!(Peer::new(socket).end().await.unwrap()),
        Err((status, _)) => json!([status, null]),
    };
    headers.push(("content-type", "application/json"));
    let body = json!({"target_id": "gt-mem"}).to_string();
    let attach = server.raw("POST", "/worker/s1/gui/attach", &headers, &body);
    let attach = attach.await.status;
    console.abort();
    json!([came.load(Ordering::SeqCst) == 1, close, attach])
}

#[tokio::test]
async fn a_console_is_for_who_holds_the_lease_and_has_the_rights() {
    let golden = golden("vncdoor");
    let cases = golden["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 52);
    let mut differ = Vec::new();
    for case in cases {
        let got = answer(case).await;
        let want = json!([case["dialled"], case["close"], case["attach"]]);
        if got != want {
            differ.push(format!("{case}: {got}"));
        }
    }
    assert!(differ.is_empty(), "{}: {differ:#?}", differ.len());
}
