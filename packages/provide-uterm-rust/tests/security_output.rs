// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of what a caller is shown of the screen of a session
//! somebody holds the lease of, and of its events wherever they are read.

#![cfg(test)]

mod server_admin_kit;
mod server_sessions_support;
mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use async_trait::async_trait;
use provide_uterm::cli::{HostedSessions, SessionParts};
use provide_uterm::hub::{
    new_real_clock, BrowserConn, OutputPolicyGate, PolicyContext, PolicyGateError, Principal,
    PrincipalRef, RestHijackRequest,
};
use provide_uterm::recording::NullStore;
use provide_uterm::redaction::RedactionRule;
use provide_uterm::server::{
    MemoryRegistry, ServerBuilder, ServerCore, WebhookOptions, WebhookRegistry, WebhookRequest,
};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::tunnel::MemStore;
use serde_json::{json, Value};
use server_admin_kit::{status, Receiver};
use server_sessions_support::EventStream;
use server_support::{golden, object, token, within, TestServer};
use server_ws_kit::{eventually, hub, worker, Setup};

/// Rules by the role of whoever reads.
struct ByRole(Value);

#[async_trait]
impl OutputPolicyGate for ByRole {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let role = context.role.unwrap().as_str();
        let rules = self.0[role].as_array().map_or(&[][..], Vec::as_slice);
        let text = |rule: &Value, key: &str| rule[key].as_str().unwrap().to_owned();
        Ok(rules
            .iter()
            .map(|rule| RedactionRule::new(text(rule, "pattern"), text(rule, "replacement")))
            .collect())
    }
}

#[tokio::test]
async fn a_leases_snapshot_is_what_its_reader_may_see() {
    let corpus = golden("security_output");
    let cases = corpus["hijack_snapshot"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let name = &case["name"];
        let policy = case["policy"].clone();
        let setup = Setup::new().hub(move |hub| {
            if !policy.is_null() {
                hub.output_policy_gate = Some(Arc::new(ByRole(policy)));
            }
        });
        let server = setup.start().await;
        let mut worker = worker(&server, "s").await;
        worker.send(case["stored"].clone()).await;
        let fresh = hub(&server).wait_for_snapshot("s", 10_000, Some(0)).await;
        assert!(fresh.is_some(), "{name}");
        let request = RestHijackRequest {
            owner: "holder".to_owned(),
            lease_s: 60,
            hijack_id: "abc123".to_owned(),
            acquired_by: Some("alice".to_owned()),
        };
        let taken = hub(&server).try_acquire_rest_hijack("s", request).await;
        taken.unwrap();
        let reader = token("alice", case["role"].as_str().unwrap(), json!({}));
        let path = "/worker/s/hijack/abc123/snapshot?wait_ms=50";
        let reply = server.get(path, &reader).await;
        assert_eq!(reply.status, 200, "{name}: {}", reply.body);
        let hidden = !case["snapshot"].to_string().contains("SECRET-1");
        assert_eq!(!reply.body.contains("SECRET-1"), hidden, "{name}");
        let reply = reply.json();
        // A worker's frame gets its defaults on the way in; the reference's was
        // put into the hub as it is.
        for (key, value) in case["snapshot"].as_object().unwrap() {
            assert_eq!(&reply["snapshot"][key], value, "{name}: {key}");
        }
        assert_eq!(reply["prompt_id"], case["prompt_id"], "{name}");
        // The server would wait for it to leave.
        drop(worker);
        server.stop().await;
    }
}

/// A server with the session `s`, whose policy hides what `policy` lists. Its
/// sessions are those of `uterm server`, which read the hub's events.
async fn serve_events(policy: Value) -> TestServer {
    let gate = (!policy.is_null()).then(|| Arc::new(ByRole(policy)) as _);
    serve_with(gate).await
}

async fn serve_with(gate: Option<Arc<dyn OutputPolicyGate>>) -> TestServer {
    let mut config = Setup::new().config;
    config.webhooks.allow_loopback_destinations = true;
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, new_real_clock(), |settings| {
        settings.output_policy_gate = gate;
    });
    let core = core.unwrap();
    let parts = SessionParts {
        hub: core.hub.clone(),
        clock: core.clock.clone(),
        recording: Arc::new(NullStore),
        detector: None,
        capture_state: None,
        tunnels: None,
        webhooks: None,
    };
    let sessions = HostedSessions::new(&config, parts).unwrap();
    let tunnels = Arc::new(MemStore::new());
    let options = WebhookOptions::for_server(&config, &core, tunnels.clone());
    let webhooks = WebhookRegistry::new(core.hub.clone(), options);
    let server = ServerBuilder::new(config, core, Arc::new(sessions))
        .webhooks(Arc::new(webhooks))
        .tunnels(tunnels)
        .test_mode(false)
        .build();
    let server = TestServer::run(server, Arc::new(MemoryRegistry::new())).await;
    let made = server.server.state().registry.create(object(json!({
        "session_id": "s", "connector_type": "telnet", "owner": "alice",
        "connector_config": {"host": "127.0.0.1", "port": 1}, "auto_start": false,
    })));
    made.await.unwrap();
    server
}

/// Holds what a reader was shown to a row: the same events, with the content
/// the row has. A worker's snapshot has more fields here than in the reference,
/// which put it into the hub as it is.
fn assert_seen(place: &str, case: &Value, shown: &[Value]) {
    let name = format!("{place}: {}", case["name"]);
    let shown: Vec<&Value> = shown
        .iter()
        .filter(|event| !event["type"].as_str().unwrap().starts_with("hijack_acq"))
        .collect();
    let seen = case["seen"].as_array().unwrap();
    let kinds = |events: &[&Value]| -> Vec<Value> {
        events.iter().map(|event| event["type"].clone()).collect()
    };
    assert_eq!(
        kinds(&shown),
        kinds(&seen.iter().collect::<Vec<_>>()),
        "{name}"
    );
    for (shown, seen) in shown.iter().zip(seen) {
        for (key, value) in seen["data"].as_object().unwrap() {
            if key != "event_seq" {
                assert_eq!(&shown["data"][key], value, "{name}: {key}");
            }
        }
        let is_hidden = !seen.to_string().contains("SECRET-1");
        assert_eq!(
            !shown.to_string().contains("SECRET-1"),
            is_hidden,
            "{name}: {shown}"
        );
    }
}

#[tokio::test]
async fn an_event_is_what_its_reader_may_see_wherever_it_is_read() {
    let corpus = golden("security_output");
    let published = corpus["event_readers"]["published"].as_array().unwrap();
    let cases = corpus["event_readers"]["cases"].as_array().unwrap();
    assert_eq!((published.len(), cases.len()), (5, 6));
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let server = serve_events(case["policy"].clone()).await;
        let mut worker = worker(&server, "s").await;
        let reader = token("alice", case["role"].as_str().unwrap(), json!({}));
        let count = case["seen"].as_array().unwrap().len();
        let pattern = case["pattern"].as_str();
        let query = pattern.map_or(String::new(), |pattern| format!("&pattern={pattern}"));

        let path = format!("/api/sessions/s/events/stream?{query}");
        let stream = EventStream::open(&server.server, &path, &reader).await;
        let mut stream = stream.ok().unwrap();
        let mut receiver = Receiver::start(|_| status(200)).await;
        // A viewer may register none, but what is registered reads as somebody.
        let reads = Principal {
            subject_id: "alice".to_owned(),
            roles: [case["role"].as_str().unwrap().to_owned()].into(),
            claims: serde_json::Map::new(),
            tenant_id: None,
        };
        let request = WebhookRequest {
            session_id: "s".to_owned(),
            url: receiver.url("/hook"),
            pattern: pattern.map(str::to_owned),
            reader: Some(BrowserConn::recipient(Some(PrincipalRef::Principal(reads)))),
            ..WebhookRequest::default()
        };
        let webhooks = server.server.state().webhooks.as_ref().unwrap();
        webhooks.register(request).await.unwrap();
        let path = format!(
            "/api/sessions/s/events/watch?timeout_ms={}&max_events={}{query}",
            if count == 0 { 500 } else { 10_000 },
            count.max(1),
        );
        let polling = async { server.get(&path, &reader).await.json()["events"].clone() };
        let hub = hub(&server);
        let bus = hub.event_bus().unwrap();
        let publishing = async {
            eventually("everybody listens", || bus.subscriber_count("s") == 3).await;
            for event in published {
                let kind = event["type"].as_str().unwrap();
                let mut data = event["data"].clone();
                if kind == "snapshot" {
                    data["type"] = "snapshot".into();
                    worker.send(data).await;
                    let fresh = hub.wait_for_snapshot("s", 10_000, Some(0)).await;
                    assert!(fresh.is_some(), "{name}");
                } else {
                    hub.append_event("s", kind, object(data));
                }
            }
        };
        let (polled, ()) = tokio::join!(within(polling), within(publishing));
        assert_seen("long poll", case, polled.as_array().unwrap());

        let mut delivered = Vec::new();
        for _ in 0..count {
            delivered.push(receiver.next().await.json()["event"].clone());
        }
        assert_seen("webhook", case, &delivered);

        if pattern.is_none() {
            let ring = server.get("/api/sessions/s/events", &reader).await.json();
            assert_seen("ring", case, ring.as_array().unwrap());
            let request = RestHijackRequest {
                owner: "holder".to_owned(),
                lease_s: 60,
                hijack_id: "abc123".to_owned(),
                acquired_by: Some("alice".to_owned()),
            };
            hub.try_acquire_rest_hijack("s", request).await.unwrap();
            let rows = server.get("/worker/s/hijack/abc123/events", &reader).await;
            let rows = rows.json()["events"].clone();
            assert_seen("hijack events", case, rows.as_array().unwrap());
        }

        bus.close_worker("s");
        let mut streamed = Vec::new();
        loop {
            let item = stream.soon().await.unwrap();
            if item["type"] == "worker_disconnected" {
                break;
            }
            streamed.push(item);
        }
        streamed.retain(|event| event["type"] != "hijack_acquired");
        assert_seen("stream", case, &streamed);
        assert!(receiver.is_quiet(), "{name}: more was delivered");
        drop(worker);
        server.stop().await;
    }
}

/// Through the API it is whoever asks for it that reads.
#[tokio::test]
async fn a_webhook_reads_as_whoever_registers_it() {
    let rules = json!([{"pattern": "SECRET", "replacement": "[hidden]"}]);
    let server = serve_events(json!({"operator": rules})).await;
    let worker = worker(&server, "s").await;
    let mut receiver = Receiver::start(|_| status(200)).await;
    for (role, text) in [("operator", "[hidden]-1"), ("admin", "SECRET-1")] {
        let reader = token("alice", role, json!({}));
        let hook = json!({"url": receiver.url("/hook")});
        let path = "/api/sessions/s/webhooks";
        let made = server.send("POST", path, &reader, Some(&hook)).await;
        assert_eq!(made.status, 200, "{}", made.body);
        let id = made.json()["webhook_id"].as_str().unwrap().to_owned();
        hub(&server).append_event("s", "term", object(json!({"data": "SECRET-1"})));
        let heard = receiver.next().await;
        assert_eq!(heard.json()["event"]["data"]["data"], text, "{role}");
        let gone = server
            .send("DELETE", &format!("{path}/{id}"), &reader, None)
            .await;
        assert!(gone.status < 300, "{}", gone.body);
    }
    drop(worker);
    server.stop().await;
}

/// Says nothing about what must be hidden.
struct Broken;

#[async_trait]
impl OutputPolicyGate for Broken {
    async fn get_redaction_rules(
        &self,
        _: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        Err(PolicyGateError("no rules".to_owned()))
    }
}

/// Who may not be shown a screen now is told so, and why.
#[tokio::test]
async fn what_cannot_be_answered_is_said_as_in_the_reference() {
    let corpus = golden("security_requests");
    let rows = corpus["unanswerable"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for row in rows {
        let state = row["state"].as_str().unwrap();
        let gate: Option<Arc<dyn OutputPolicyGate>> = match state {
            "policy fails" => Some(Arc::new(Broken)),
            _ => None,
        };
        let server = serve_with(gate).await;
        let mut worker = worker(&server, "s").await;
        worker
            .send(json!({"type": "snapshot", "screen": "$ ", "ts": 1.0}))
            .await;
        let hub = hub(&server);
        assert!(hub.wait_for_snapshot("s", 10_000, Some(0)).await.is_some());
        let request = RestHijackRequest {
            owner: "o".to_owned(),
            lease_s: 60,
            hijack_id: "abc123".to_owned(),
            acquired_by: Some("alice".to_owned()),
        };
        hub.try_acquire_rest_hijack("s", request).await.unwrap();
        let bus = hub.event_bus().unwrap();
        let mut watchers = Vec::new();
        if state == "watched by all" {
            while let Ok(watcher) = bus.watch("s", None, None) {
                watchers.push(watcher);
            }
        }
        let watched = bus.subscriber_count("s");
        let admin = token("alice", "admin", json!({}));
        let path = row["path"].as_str().unwrap();
        let path = path.replace("/s1/", "/s/").replace("{lease}", "abc123");
        let body = row["body"].as_str();
        let body = body.map(|body| serde_json::from_str(body).unwrap());
        let method = row["method"].as_str().unwrap();
        let reply = server.send(method, &path, &admin, body.as_ref()).await;
        assert_eq!(
            reply.status, row["status"],
            "{state} {path}: {}",
            reply.body
        );
        if row["status"] != 200 {
            assert_eq!(reply.json(), json!({"detail": row["detail"]}), "{path}");
        }
        // No webhook was left behind, and nobody watches in vain.
        let hooks = server.get("/api/sessions/s/webhooks", &admin).await;
        assert_eq!(hooks.json(), json!({"webhooks": []}), "{path}");
        assert_eq!(bus.subscriber_count("s"), watched, "{path}");
        drop(worker);
        server.stop().await;
    }
}

/// An event nobody has judged is shown to nobody.
#[tokio::test]
async fn events_are_not_shown_without_the_policy() {
    let gate: Arc<dyn OutputPolicyGate> = Arc::new(Broken);
    let server = serve_with(Some(gate)).await;
    let worker = worker(&server, "s").await;
    let reader = token("alice", "operator", json!({}));
    let path = "/api/sessions/s/events/stream";
    let stream = EventStream::open(&server.server, path, &reader).await;
    let mut stream = stream.ok().unwrap();
    let mut receiver = Receiver::start(|_| status(200)).await;
    let hook = json!({"url": receiver.url("/hook")});
    let path = "/api/sessions/s/webhooks";
    let made = server.send("POST", path, &reader, Some(&hook)).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let path = "/api/sessions/s/events/watch?timeout_ms=10000";
    let hub = hub(&server);
    let bus = hub.event_bus().unwrap();
    let publishing = async {
        eventually("everybody listens", || bus.subscriber_count("s") == 3).await;
        hub.append_event("s", "term", object(json!({"data": "SECRET-1"})));
    };
    let (polled, ()) = tokio::join!(within(server.get(path, &reader)), publishing);
    let ring = server.get("/api/sessions/s/events", &reader).await;
    for refused in [polled, ring] {
        assert!(refused.status >= 500, "{}", refused.body);
        assert!(!refused.body.contains("SECRET-1"));
    }
    assert_eq!(stream.soon().await, None);
    // What is no terminal content needs no policy.
    hub.append_event("s", "hijack_step", object(json!({"owner": "alice"})));
    assert_eq!(receiver.next().await.json()["event"]["type"], "hijack_step");
    drop(worker);
    server.stop().await;
}
