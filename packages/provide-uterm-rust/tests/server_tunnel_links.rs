// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a tunnel's link is good for: the terminal, beside whatever its holder
//! may do by himself. The reference's corpus of who may ask what.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{
    MemoryRegistry, ServerBuilder, ServerCore, WebhookOptions, WebhookRegistry,
};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::tunnel::{hash_token, MemStore, Store as _, TokenRecord};
use serde_json::{json, Value};
use server_support::{config, golden, token, TestServer, WORKER_TOKEN};
use server_ws_kit::Peer;
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;

/// A server with a session that is shared by a tunnel, and with its worker.
async fn tunnelled() -> (TestServer, WebSocketStream<TcpStream>) {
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
    let server = ServerBuilder::new(config, core, registry.clone())
        .webhooks(webhooks)
        .tunnels(tunnels)
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    for id in ["s1", "s2"] {
        server.add_session(id, Some("alice"), "private");
    }
    let worker = server.websocket("/ws/worker/s1/term", WORKER_TOKEN).await;
    (server, worker.unwrap())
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

async fn status(request: &Value, headers: &[(&'static str, String)]) -> u16 {
    let (server, _worker) = tunnelled().await;
    let mut path = request["path"].as_str().unwrap().to_owned();
    if path.contains("{lease}") {
        let acquire = "/worker/s1/hijack/acquire";
        let admin = &server.tokens.admin;
        let taken = server.send("POST", acquire, admin, Some(&json!({}))).await;
        path = path.replace("{lease}", taken.json()["hijack_id"].as_str().unwrap());
    }
    let mut headers = borrowed(headers);
    headers.push(("content-type", "application/json"));
    let body = match &request["body"] {
        Value::Null => String::new(),
        body => body.to_string(),
    };
    let method = request["method"].as_str().unwrap();
    server.raw(method, &path, &headers, &body).await.status
}

/// The role in the `hello` of a browser's socket, if it is let in.
async fn role(headers: &[(&'static str, String)]) -> Value {
    let (server, _worker) = tunnelled().await;
    let path = "/ws/browser/s1/term";
    let Ok(browser) = server.websocket_with(path, &borrowed(headers)).await else {
        return Value::Null;
    };
    let greeting = Peer::new(browser).try_next().await;
    greeting.map_or(Value::Null, |mut hello| hello["role"].take())
}

#[tokio::test]
async fn a_link_is_for_the_terminal_and_stands_beside_the_sign_in() {
    let corpus = golden("security_requests");
    let links = &corpus["tunnel_links"];
    let requests = links["requests"].as_array().unwrap();
    let cases = links["cases"].as_array().unwrap();
    assert_eq!((requests.len(), cases.len()), (23, 15));
    let mut differ = Vec::new();
    for case in cases {
        let headers = headers(&case["who"], &case["link"]);
        let who = format!("{} with {}", case["who"], case["link"]);
        for (request, want) in requests.iter().zip(case["statuses"].as_array().unwrap()) {
            let got = status(request, &headers).await;
            if *want != got {
                differ.push(format!("{who}: {request}: {got}, not {want}"));
            }
        }
        let got = role(&headers).await;
        if case["role"] != got {
            differ.push(format!("{who}: {got}, not {}", case["role"]));
        }
    }
    assert!(differ.is_empty(), "{}: {differ:#?}", differ.len());
}
