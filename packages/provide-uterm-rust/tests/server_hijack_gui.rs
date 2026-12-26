// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphical consoles over REST.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::{Arc, Mutex, MutexGuard};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use provide_uterm::graphical::{Definition, InMemoryRegistry, Registry as _, Scope};
use provide_uterm::gui::{GraphicalSession, GuiError, MemoryGraphicalSession, RgbaImage};
use provide_uterm::hub::RestHijackRequest;
use serde_json::{json, Value};
use server_support::{golden, token, Reply, TestServer};
use server_ws_kit::{hub, worker, Peer, Setup};
use tokio::net::TcpListener;

const WORKER: &str = "gui-worker";
const LEASE: &str = "00000000-0000-0000-0000-000000000000";
const TENANT: &str = "acme";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// A console in memory that notes what is done to it, or fails.
struct Recorder {
    inner: MemoryGraphicalSession,
    calls: Mutex<Vec<Value>>,
    /// Calls that still succeed; `None` for all.
    good_for: Mutex<Option<usize>>,
    closed: Mutex<bool>,
}

impl Recorder {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemoryGraphicalSession::new(6, 4),
            calls: Mutex::default(),
            good_for: Mutex::default(),
            closed: Mutex::default(),
        })
    }

    fn note(&self, call: Value) -> Result<(), GuiError> {
        if let Some(left) = lock(&self.good_for).as_mut() {
            if *left == 0 {
                return Err(GuiError::Session("console at 10.0.0.7 is gone".into()));
            }
            *left -= 1;
        }
        lock(&self.calls).push(call);
        Ok(())
    }
}

impl GraphicalSession for Recorder {
    fn screenshot(&self) -> Result<RgbaImage, GuiError> {
        self.note(json!(["screenshot"]))?;
        self.inner.screenshot()
    }

    fn inject_pointer(&self, x: i64, y: i64, mask: u8) -> Result<(), GuiError> {
        self.note(json!(["pointer", x, y, mask]))?;
        self.inner.inject_pointer(x, y, mask)
    }

    fn inject_key(&self, sym: u32, down: bool) -> Result<(), GuiError> {
        self.note(json!(["key", sym, down]))?;
        self.inner.inject_key(sym, down)
    }

    fn close(&self) -> Result<(), GuiError> {
        *lock(&self.closed) = true;
        Ok(())
    }
}

fn target(id: &str, tenant: &str, protocol: &str) -> Definition {
    Definition {
        target_id: id.to_owned(),
        tenant_id: tenant.to_owned(),
        display_name: id.to_owned(),
        protocol: protocol.to_owned(),
        width: 6,
        height: 4,
        ..Definition::default()
    }
}

/// A target that lives at `endpoint`.
fn at(id: &str, protocol: &str, endpoint: &str) -> Definition {
    let mut target = target(id, TENANT, protocol);
    target.endpoint = Some(endpoint.to_owned());
    target.config.insert("vm_name".to_owned(), "vm-1".into());
    target
        .config
        .insert("insecure_no_tls".to_owned(), true.into());
    target
}

async fn start(targets: Vec<Definition>) -> TestServer {
    let registry = Arc::new(InMemoryRegistry::new());
    for target in targets {
        let scope = Scope::for_tenant(&target.tenant_id).unwrap();
        registry.create(&scope, &target).unwrap();
    }
    let server = Setup::new()
        .build(move |builder| builder.graphical(registry))
        .start()
        .await;
    server.add_session_of(TENANT, WORKER, Some("u1"), "public");
    server
}

fn admin(tenant: Option<&str>) -> String {
    let claims = tenant.map_or(json!({}), |tenant| json!({"tenant_id": tenant}));
    token("u1", "admin", claims)
}

async fn attach(server: &TestServer, target: &str) -> Reply {
    let path = format!("/worker/{WORKER}/gui/attach");
    let body = json!({"target_id": target});
    server
        .send("POST", &path, &admin(Some(TENANT)), Some(&body))
        .await
}

async fn lease(server: &TestServer, acquired_by: Option<&str>) -> Peer {
    let peer = worker(server, WORKER).await;
    let request = RestHijackRequest {
        owner: "operator".to_owned(),
        lease_s: 60,
        hijack_id: LEASE.to_owned(),
        acquired_by: acquired_by.map(str::to_owned),
    };
    let taken = hub(server).try_acquire_rest_hijack(WORKER, request).await;
    assert!(taken.is_ok());
    peer
}

fn give(server: &TestServer, console: Arc<dyn GraphicalSession>) {
    let hub = hub(server);
    let _ = hub.get_or_create(WORKER);
    let end = hub.registry().session_end(WORKER);
    let attached = hub.registry().attach_console(WORKER, console, &end);
    assert!(attached.is_ok());
}

/// The reference's answers and what reached the console.
#[tokio::test]
async fn recorded_requests() {
    let golden = golden("guiroutes");
    let mut replayed = 0;
    for case in golden["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        // Here litevirt is spoken.
        if case["body"]["target_id"] == "gt-litevirt" {
            continue;
        }
        let server = start(vec![
            target("gt-mem", TENANT, "memory"),
            target("gt-other", "other", "memory"),
        ])
        .await;
        let mut peer = None;
        if case["path"].as_str().unwrap().contains("hijack_id") && case["has_lease"] != false {
            let by = case.get("acquired_by");
            let by = by.map_or(Some("acme/u1"), Value::as_str);
            peer = Some(lease(&server, by).await);
        } else if case["known_worker"] == true {
            peer = Some(worker(&server, WORKER).await);
        }
        let console = Recorder::new();
        if case["attached"] == true {
            for point in case["drawn"].as_array().into_iter().flatten() {
                let at = |n: usize| point[n].as_i64().unwrap();
                console.inner.inject_pointer(at(0), at(1), 1).unwrap();
            }
            give(&server, Arc::<Recorder>::clone(&console));
        }
        let tenant = case.get("tenant").map_or(Some(TENANT), Value::as_str);
        // A blank claim is refused with the token, before any route.
        let tenant = tenant.filter(|tenant| !tenant.trim().is_empty());
        let caller = if case["allow"] == false {
            token(
                "u1",
                "admin",
                json!({"scope": "session.read session.control.hijack"}),
            )
        } else {
            admin(tenant)
        };
        let path = case["path"].as_str().unwrap();
        let path = path
            .replace("{worker_id}", WORKER)
            .replace("{hijack_id}", LEASE);
        let method = if path.ends_with("screenshot") {
            "GET"
        } else {
            "POST"
        };
        let reply = if case["bad_json"] == true {
            let bearer = format!("Bearer {caller}");
            let headers = [("Authorization", bearer.as_str())];
            server.raw(method, &path, &headers, "{not json").await
        } else {
            server.send(method, &path, &caller, case.get("body")).await
        };
        assert_eq!(reply.status, case["status"], "{name}: {}", reply.body);
        let (mut actual, mut expected) = (reply.json(), case["response"].clone());
        if let Some(png) = expected.get("screenshot").cloned() {
            let pixels = |value: &Value| {
                let png = STANDARD.decode(value.as_str().unwrap()).unwrap();
                image::load_from_memory(&png).unwrap().into_rgba8()
            };
            assert_eq!(pixels(&actual["screenshot"]), pixels(&png), "{name}");
            assert!(actual["lease_expires_at"].is_f64(), "{name}");
            for field in ["screenshot", "lease_expires_at"] {
                actual[field] = Value::Null;
                expected[field] = Value::Null;
            }
        }
        assert_eq!(actual.to_string(), expected.to_string(), "{name}");
        let mut calls = lock(&console.calls).clone();
        calls.retain(|call| call[0] != "screenshot");
        assert_eq!(Value::Array(calls), case["calls"], "{name}");
        if let Some(pixels) = case["console"].as_str() {
            let console = hub(&server).registry().graphical_session(WORKER).unwrap();
            let shown = console.screenshot().unwrap();
            let shown = STANDARD.encode(shown.pixels());
            assert_eq!(shown, pixels, "{name}");
        }
        if let Some(mut peer) = peer {
            tokio::join!(peer.end(), server.stop());
        } else {
            server.stop().await;
        }
        replayed += 1;
    }
    assert_eq!(replayed, 55);
}

/// What went wrong with a console is for the log.
#[tokio::test]
async fn a_failing_console() {
    let server = start(Vec::new()).await;
    let _peer = lease(&server, Some("acme/u1")).await;
    let caller = admin(Some(TENANT));
    for (verb, body, good_for) in [
        ("screenshot", None, 0),
        ("click", Some(json!({"x": 1, "y": 1})), 0),
        ("click", Some(json!({"x": 1, "y": 1})), 1),
        ("type", Some(json!({"text": "ab"})), 0),
        ("type", Some(json!({"text": "ab"})), 3),
        ("key", Some(json!({"key_name": "Tab"})), 0),
        ("key", Some(json!({"key_name": "Tab"})), 1),
        ("drag", Some(json!({})), 0),
        ("drag", Some(json!({})), 1),
        ("drag", Some(json!({})), 2),
    ] {
        let console = Recorder::new();
        *lock(&console.good_for) = Some(good_for);
        give(&server, Arc::<Recorder>::clone(&console));
        let path = format!("/worker/{WORKER}/hijack/{LEASE}/gui/{verb}");
        let method = if body.is_none() { "GET" } else { "POST" };
        let reply = server.send(method, &path, &caller, body.as_ref()).await;
        assert_eq!(reply.status, 500, "{verb}");
        assert!(!reply.body.contains("10.0.0.7"), "{}", reply.body);
        assert!(reply.json()["detail"].is_string());
        assert_eq!(lock(&console.calls).len(), good_for, "{verb}");
    }
    server.stop().await;
}

/// The console a new one replaces is closed.
#[tokio::test]
async fn attaching_again_closes_the_old_console() {
    let server = start(vec![target("gt-mem", TENANT, "memory")]).await;
    let old = Recorder::new();
    give(&server, Arc::<Recorder>::clone(&old));
    assert_eq!(attach(&server, "gt-mem").await.status, 200);
    assert!(*lock(&old.closed));
    server.stop().await;
}

/// Destinations nobody may reach are refused before anything is dialled, and
/// the caller learns nothing about them.
#[tokio::test]
async fn forbidden_destinations() {
    let fixed = "invalid endpoint: the target's host is not an allowed destination";
    let hosts = [
        "169.254.169.254",
        "metadata.google.internal",
        "100.100.100.200",
    ];
    for protocol in ["rfb", "litevirt"] {
        for host in hosts {
            let server = start(vec![at("gt", protocol, &format!("{host}:5900"))]).await;
            let reply = attach(&server, "gt").await;
            assert_eq!(
                (reply.status, reply.json()),
                (403, json!({"error": fixed})),
                "{protocol} {host}"
            );
            assert!(hub(&server).registry().graphical_session(WORKER).is_none());
            server.stop().await;
        }
    }
}

/// A console that is not there, or is no console, is a fixed text too.
#[tokio::test]
async fn consoles_that_do_not_answer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = listener.local_addr().unwrap();
    drop(listener);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rude = listener.local_addr().unwrap();
    let hangs_up = tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    for (protocol, error) in [
        ("rfb", "rfb connect failed"),
        ("litevirt", "litevirt connect failed"),
    ] {
        for address in [closed, rude] {
            let server = start(vec![at("gt", protocol, &address.to_string())]).await;
            let reply = attach(&server, "gt").await;
            assert!(
                matches!(reply.status, 500 | 502),
                "{protocol}: {}",
                reply.status
            );
            let text = reply.json()["error"].as_str().unwrap().to_owned();
            let expected = [error, "gui handshake failed"];
            assert!(expected.iter().any(|e| text.starts_with(e)), "{text}");
            assert!(!text.contains(&address.port().to_string()), "{text}");
            server.stop().await;
        }
    }
    hangs_up.abort();
}

/// Reading the console and driving it are for the principal that holds the
/// lease. Knowing its id is not enough.
#[tokio::test]
async fn a_leased_console_is_its_holders() {
    let corpus = golden("security_connectors");
    let cases = corpus["gui_lease"].as_array().unwrap();
    assert_eq!(cases.len(), 6);
    for case in cases {
        let server = start(Vec::new()).await;
        let _peer = lease(&server, case["acquired_by"].as_str()).await;
        give(&server, Recorder::new());
        // Every caller has a name here, so one without is one nobody knows.
        let caller = case["caller"].as_str().unwrap_or("nobody");
        let caller = token(caller, "admin", json!({"tenant_id": TENANT}));
        let verbs = case["status"].as_object().unwrap();
        assert_eq!(verbs.len(), 5);
        for (verb, status) in verbs {
            let path = format!("/worker/{WORKER}/hijack/{LEASE}/gui/{verb}");
            let body = (verb != "screenshot").then(|| json!({}));
            let method = if body.is_none() { "GET" } else { "POST" };
            let reply = server.send(method, &path, &caller, body.as_ref()).await;
            assert_eq!(reply.status, *status, "{case}: {verb}");
        }
        server.stop().await;
    }
}
