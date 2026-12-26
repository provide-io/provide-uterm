// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of whom a server believes: a browser's role from a
//! policy webhook, and who may give a lease back.

#![cfg(test)]

mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use axum::body::Body;
use axum::response::Response;
use provide_uterm::hub::{ManualClock, RestHijackRequest};
use provide_uterm::people::identity_in;
use provide_uterm::serverauth::{
    AuthorizationProvider as _, Egress, Principal, Role, WebhookAuthorizationProvider,
    WebhookAuthzOptions,
};
use provide_uterm::serverconfig::Secret;
use provide_uterm::tunnel::{hash_token, TokenRecord};
use serde_json::json;
use server_admin_kit::{Names, Receiver};
use server_support::{golden, session, token, within, WORKER_TOKEN};
use server_ws_kit::{hub, worker, Peer, Setup};

#[tokio::test]
async fn a_browser_role_is_taken_only_from_a_signed_answer() {
    let corpus = golden("security_identity")["webhook_browser_role"].take();
    let clock = Arc::new(ManualClock::new(corpus["now"].as_f64().unwrap()));
    clock.set_step(0.0);
    let cases = corpus["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    for case in cases {
        let answer = case.clone();
        let engine = Receiver::start(move |_| {
            let status = u16::try_from(answer["status"].as_u64().unwrap()).unwrap();
            let mut response = Response::builder().status(status);
            for (name, value) in answer["headers"].as_object().unwrap() {
                response = response.header(name, value.as_str().unwrap());
            }
            let body = answer["body"].as_str().unwrap().to_owned();
            response.body(Body::from(body)).unwrap()
        })
        .await;
        let options = WebhookAuthzOptions {
            secret: case["secret"].as_str().map(Secret::from),
            ..WebhookAuthzOptions::new(engine.url("/decide"))
        };
        let clock = Arc::<ManualClock>::clone(&clock);
        let provider =
            WebhookAuthorizationProvider::new(options, Egress::direct(Names::of(&[])), clock);
        let caller = Principal::new("alice", [Role::Viewer]);
        let session = session("session-a", None, "public");
        let role = provider.resolve_browser_role(&caller, &session).await;
        assert_eq!(case["role"], role.as_str(), "{}", case["name"]);
    }
}

/// The lease is somebody's from the moment there is one: nothing happens
/// between its creation and the attempt to give it back.
#[tokio::test]
async fn a_lease_is_given_back_only_by_those_it_concerns() {
    let corpus = golden("security_identity");
    let cases = corpus["hijack_lease"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    for case in cases {
        let server = Setup::new().start().await;
        let owner = case["session_owner"].as_str();
        let mut session = session("w1", owner, "public");
        session.tenant_id = case["tenant"].as_str().map(str::to_owned);
        server.registry.insert(session);
        let _worker = worker(&server, "w1").await;
        let request = RestHijackRequest {
            owner: "a label anybody can choose".to_owned(),
            lease_s: 60,
            hijack_id: "abc123".to_owned(),
            acquired_by: case["acquired_by"]
                .as_str()
                .map(|name| identity_in(case["tenant"].as_str(), name)),
        };
        let taken = hub(&server).try_acquire_rest_hijack("w1", request).await;
        taken.unwrap();
        // An admin of this one session may ask, which only its owner could
        // otherwise, and is no admin of the server.
        let mut claims = json!({"tenant_id": case["requester_tenant"]});
        if case["admin"] == false {
            claims["admin_session_scope"] = "w1".into();
        }
        let requester = token(case["requester"].as_str().unwrap(), "admin", claims);
        let path = "/worker/w1/hijack/abc123/release";
        let reply = server.send("POST", path, &requester, None).await;
        assert_eq!(case["status"], reply.status, "{}", case["name"]);
        let left = hub(&server).get_rest_session("w1", "abc123").await.unwrap();
        assert_eq!(left.is_some(), reply.status != 200, "{}", case["name"]);
    }
}

/// Who may register as a worker, and as a tunnel's agent. `presented` is null
/// for a request without credentials.
#[tokio::test]
async fn a_worker_is_admitted_by_token_or_where_the_program_asks_for_none() {
    let corpus = golden("security_identity");
    let cases = corpus["worker_admission"].as_array().unwrap();
    assert_eq!(cases.len(), 22);
    for case in cases {
        let token = case["hub_token"].as_str().map(str::to_owned);
        let without_token = case["allow_workers_without_token"] == true;
        let setup = Setup::new().hub(move |hub| {
            hub.worker_token = token;
            hub.allow_workers_without_token = without_token;
        });
        let server = setup.start().await;
        if let Some(token) = case["tunnel_token"].as_str() {
            let record = TokenRecord {
                worker_token_hash: hash_token(token),
                share_token_hash: hash_token("another-share-token"),
                control_token_hash: hash_token("another-control-token"),
                expires_at: f64::MAX,
                ..TokenRecord::default()
            };
            server.server.state().tunnels.put_token("w1", record);
        }
        for (route, path) in [("worker", "/ws/worker/w1/term"), ("tunnel", "/tunnel/w1")] {
            let bearer = case["presented"]
                .as_str()
                .map(|token| format!("Bearer {token}"));
            let headers = bearer.as_deref().map(|bearer| ("authorization", bearer));
            let admitted = match server.websocket_with(path, headers.as_slice()).await {
                Ok(socket) => {
                    let mut peer = Peer::new(socket);
                    let registered = async {
                        while !hub(&server).registry().contains("w1") {
                            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        }
                    };
                    tokio::select! {
                        () = registered => true,
                        end = peer.end() => {
                            let refusal = (1008, "authentication required".to_owned());
                            assert_eq!(end, Some(refusal), "{case}");
                            false
                        }
                    }
                }
                Err((status, _)) => {
                    assert_eq!(status, 401, "{case}");
                    false
                }
            };
            assert_eq!(case[route], admitted, "{route} {case}");
            within(async {
                while hub(&server).registry().contains("w1") {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await;
        }
        server.stop().await;
    }
}

/// Signed in or not, nobody is a worker of a hub that has no token for them.
#[tokio::test]
async fn a_user_is_no_worker_of_a_hub_without_a_token() {
    let server = Setup::new()
        .hub(|hub| hub.worker_token = None)
        .start()
        .await;
    for path in ["/ws/worker/w1/term", "/tunnel/w1"] {
        for user in [&server.tokens.admin, &server.tokens.viewer] {
            let mut socket = Peer::new(server.websocket(path, user).await.unwrap());
            let refusal = (1008, "authentication required".to_owned());
            assert_eq!(socket.end().await, Some(refusal), "{path}");
        }
        // The configuration names a token, but the hub decides.
        let refused = server.websocket(path, WORKER_TOKEN).await;
        assert_eq!(refused.unwrap_err().0, 401, "{path}");
    }
    server.stop().await;
}

/// A tunnel whose token has run out is still a tunnel with a token.
#[tokio::test]
async fn an_expired_tunnel_is_not_open_to_everybody() {
    let setup = Setup::new().hub(|hub| {
        hub.worker_token = None;
        hub.allow_workers_without_token = true;
    });
    let server = setup.start().await;
    let record = TokenRecord {
        worker_token_hash: hash_token("tunnel-token"),
        expires_at: 1.0,
        ..TokenRecord::default()
    };
    server.server.state().tunnels.put_token("w1", record);
    for token in ["", "tunnel-token"] {
        let refused = server.websocket("/tunnel/w1", token).await;
        assert_eq!(refused.unwrap_err().0, 401);
    }
    server.stop().await;
}
