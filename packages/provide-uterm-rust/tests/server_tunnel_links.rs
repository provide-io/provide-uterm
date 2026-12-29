// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a tunnel's link is good for: the terminal, beside whatever its holder
//! may do by himself. And who has to do with a `ushell`: admins, and by no link.
//! The reference's corpora of who may ask what.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use provide_uterm::hub::{new_real_clock, RestHijackRequest};
use provide_uterm::server::{
    MemoryRegistry, ServerBuilder, ServerCore, WebhookOptions, WebhookRegistry,
};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectionProfile, FileProfileStore, SessionDefinition,
};
use provide_uterm::tunnel::{hash_token, MemStore, Store as _, TokenRecord};
use serde_json::{json, Value};
use server_support::{config, golden, session, token, within, TestServer, WORKER_TOKEN};
use server_ws_kit::Peer;
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tower::ServiceExt as _;

/// A server with a session of `kind` that is shared by a tunnel, and with its
/// worker.
struct Tunnelled {
    server: TestServer,
    worker: WebSocketStream<TcpStream>,
    _profiles: tempfile::TempDir,
}

impl Tunnelled {
    async fn stop(self) {
        drop(self.worker);
        self.server.stop().await;
    }
}

async fn tunnelled(kind: &str) -> Tunnelled {
    let mut config = config();
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    let tunnels = Arc::new(MemStore::new());
    let record = TokenRecord {
        share_token_hash: hash_token("share"),
        control_token_hash: hash_token("control"),
        expires_at: f64::MAX,
        ..TokenRecord::default()
    };
    tunnels.put_token("s1", record);
    let options = WebhookOptions::for_server(&config, &core, tunnels.clone());
    let webhooks = Arc::new(WebhookRegistry::new(core.hub.clone(), options));
    let registry = Arc::new(MemoryRegistry::new());
    let directory = tempfile::tempdir().unwrap();
    let profiles = FileProfileStore::new(directory.path(), new_real_clock());
    let visibility = if kind == "ushell" {
        profiles.create_profile(hers(kind)).unwrap();
        "public"
    } else {
        "private"
    };
    let server = ServerBuilder::new(config, core, registry.clone())
        .profiles(Arc::new(profiles))
        .webhooks(webhooks)
        .tunnels(tunnels)
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    for id in ["s1", "s2"] {
        let session = SessionDefinition {
            connector_type: kind.to_owned(),
            ..session(id, Some("alice"), visibility)
        };
        server.registry.insert(session);
    }
    let worker = server
        .websocket("/ws/worker/s1/term", WORKER_TOKEN)
        .await
        .unwrap();
    within(async {
        while !server.server.state().hub.has_worker_socket("s1") {
            tokio::task::yield_now().await;
        }
    })
    .await;
    Tunnelled {
        server,
        worker,
        _profiles: directory,
    }
}

/// A profile of alice's that everybody may see but for its `kind`.
fn hers(kind: &str) -> ConnectionProfile {
    let profile = json!({
        "profile_id": "p1", "owner": "alice", "name": "hers", "connector_type": kind,
        "visibility": "shared", "created_at": 1.0, "updated_at": 1.0,
    });
    ConnectionProfile::from_value(&ConfigValue::from(&profile)).unwrap()
}

/// The headers of one who signed in as `who`, or not, and holds `link`.
fn headers(who: &Value, link: &Value) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    if let Some(subject) = who["x-uterm-principal"].as_str() {
        let role = who["x-uterm-role"].as_str().unwrap();
        let bearer = format!("Bearer {}", token(subject, role, json!({})));
        headers.push(("authorization", bearer));
    }
    if let Some(link) = link.as_str() {
        headers.push(("cookie", format!("uterm_tunnel_s1={link}")));
    }
    headers
}

fn borrowed<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    let headers = headers.iter();
    headers
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

async fn status(kind: &str, request: &Value, headers: &[(&'static str, String)]) -> u16 {
    let tunnelled = tunnelled(kind).await;
    let server = &tunnelled.server;
    let mut path = request["path"].as_str().unwrap().to_owned();
    if path.contains("{lease}") {
        let acquire = "/worker/s1/hijack/acquire";
        let admin = &server.tokens.admin;
        let taken = server.send("POST", acquire, admin, Some(&json!({}))).await;
        path = path.replace("{lease}", taken.json()["hijack_id"].as_str().unwrap());
    }
    let body = match &request["body"] {
        Value::Null => String::new(),
        body => body.to_string(),
    };
    let method = request["method"].as_str().unwrap();
    // Each row still gets a fresh server and live worker. Dispatch the HTTP
    // table through its router without a second connection for every cell.
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", server.address.to_string())
        .header("content-type", "application/json")
        .header("content-length", body.len());
    for (name, value) in borrowed(headers) {
        builder = builder.header(name, value);
    }
    let request = builder.body(Body::from(body)).unwrap();
    let reply = within(server.server.handler().oneshot(request))
        .await
        .unwrap();
    let status = reply.status().as_u16();
    drop(reply);
    tunnelled.stop().await;
    status
}

/// The role in the `hello` of a browser's socket, if it is let in.
async fn role(kind: &str, headers: &[(&'static str, String)]) -> Value {
    let tunnelled = tunnelled(kind).await;
    let server = &tunnelled.server;
    let path = "/ws/browser/s1/term";
    let greeting = match server.websocket_with(path, &borrowed(headers)).await {
        Ok(browser) => Peer::new(browser).try_next().await.ok(),
        Err(_) => None,
    };
    tunnelled.stop().await;
    greeting.map_or(Value::Null, |mut hello| hello["role"].take())
}

/// The ids that a list shows, or null when there is none for this caller.
async fn listed(kind: &str, headers: &[(&'static str, String)], what: &str, id: &str) -> Value {
    let tunnelled = tunnelled(kind).await;
    let path = format!("/api/{what}");
    let reply = tunnelled
        .server
        .raw("GET", &path, &borrowed(headers), "")
        .await;
    tunnelled.stop().await;
    if reply.status != 200 {
        return Value::Null;
    }
    let shown = reply.json();
    let ids = shown.as_array().unwrap().iter().map(|one| &one[id]);
    let mut ids: Vec<_> = ids.map(|id| id.as_str().unwrap().to_owned()).collect();
    ids.sort();
    json!(ids)
}

/// Asks what each caller of a section asked, and says where the answers differ.
async fn differing(kind: &str, section: &Value) -> Vec<String> {
    let mut differ = Vec::new();
    for case in section["cases"].as_array().unwrap() {
        let headers = headers(&case["who"], &case["link"]);
        let who = format!("{} with {}", case["who"], case["link"]);
        let requests = section["requests"].as_array().unwrap();
        for (request, want) in requests.iter().zip(case["statuses"].as_array().unwrap()) {
            let got = status(kind, request, &headers).await;
            if *want != got {
                differ.push(format!("{who}: {request}: {got}, not {want}"));
            }
        }
        let mut answers = vec![("role", role(kind, &headers).await)];
        if case.get("listed").is_some() {
            let sessions = listed(kind, &headers, "sessions", "session_id").await;
            let profiles = listed(kind, &headers, "profiles", "profile_id").await;
            answers.extend([("listed", sessions), ("profiles", profiles)]);
        }
        for (what, got) in answers {
            if case[what] != got {
                differ.push(format!("{who}: {what}: {got}, not {}", case[what]));
            }
        }
    }
    differ
}

fn sizes(section: &Value) -> (usize, usize) {
    let size = |name: &str| section[name].as_array().unwrap().len();
    (size("requests"), size("cases"))
}

#[tokio::test]
async fn a_link_is_for_the_terminal_and_stands_beside_the_sign_in() {
    let section = &golden("security_requests")["tunnel_links"];
    assert_eq!(sizes(section), (23, 15));
    let differ = differing("shell", section).await;
    assert!(differ.is_empty(), "{}: {differ:#?}", differ.len());
}

/// Who may attach a console may look at it: whoever has the capability, and may
/// drive this session by himself or by a control link. The lease is nobody's.
#[tokio::test]
async fn a_console_shows_itself_to_whoever_drives_the_session() {
    let corpus = golden("security_requests");
    for (kind, section) in [("shell", "tunnel_links"), ("ushell", "ushell")] {
        for case in corpus[section]["cases"].as_array().unwrap() {
            let (who, link) = (&case["who"], &case["link"]);
            let tunnelled = tunnelled(kind).await;
            let hub = &tunnelled.server.server.state().hub;
            let lease = RestHijackRequest {
                owner: "page".to_owned(),
                lease_s: 60,
                hijack_id: "abc123".to_owned(),
                acquired_by: None,
            };
            hub.try_acquire_rest_hijack("s1", lease).await.unwrap();
            let headers = headers(who, link);
            let path = "/worker/s1/hijack/abc123/gui/vnc?target_id=t";
            let socket = tunnelled
                .server
                .websocket_with(path, &borrowed(&headers))
                .await;
            let answer = match socket {
                Ok(socket) => Peer::new(socket).end().await.unwrap().1,
                Err((status, _)) => status.to_string(),
            };
            let role = who["x-uterm-role"].as_str().unwrap_or_default();
            let driven = kind == "shell" && link == "control" && role == "operator";
            let want = match role {
                "" if link.is_null() => "401",
                _ if driven || role == "admin" => "upstream unavailable",
                _ => "insufficient privileges",
            };
            tunnelled.stop().await;
            assert_eq!(answer, want, "{kind}: {who}, {link}");
        }
    }
}

#[tokio::test]
async fn only_admins_have_to_do_with_a_ushell() {
    let section = &golden("security_requests")["ushell"];
    assert_eq!(sizes(section), (39, 15));
    let differ = differing("ushell", section).await;
    assert!(differ.is_empty(), "{}: {differ:#?}", differ.len());
}
