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
use provide_uterm::serverauth::{
    AuthorizationProvider as _, Egress, Principal, Role, WebhookAuthorizationProvider,
    WebhookAuthzOptions,
};
use provide_uterm::serverconfig::Secret;
use serde_json::json;
use server_admin_kit::{Names, Receiver};
use server_support::{golden, session, token};
use server_ws_kit::{hub, worker, Setup};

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
    assert_eq!(cases.len(), 5);
    for case in cases {
        let server = Setup::new().start().await;
        server.add_session("w1", case["session_owner"].as_str(), "public");
        let _worker = worker(&server, "w1").await;
        let request = RestHijackRequest {
            owner: "a label anybody can choose".to_owned(),
            lease_s: 60,
            hijack_id: "abc123".to_owned(),
            acquired_by: case["acquired_by"].as_str().map(str::to_owned),
        };
        let taken = hub(&server).try_acquire_rest_hijack("w1", request).await;
        assert_eq!(
            taken.unwrap().acquired_by.as_deref(),
            case["acquired_by"].as_str()
        );
        // An admin of this one session may ask, which only its owner could
        // otherwise, and is no admin of the server.
        let claims = if case["admin"] == true {
            json!({})
        } else {
            json!({"admin_session_scope": "w1"})
        };
        let requester = token(case["requester"].as_str().unwrap(), "admin", claims);
        let path = "/worker/w1/hijack/abc123/release";
        let reply = server.send("POST", path, &requester, None).await;
        assert_eq!(case["status"], reply.status, "{}", case["name"]);
        let left = hub(&server).get_rest_session("w1", "abc123").await.unwrap();
        assert_eq!(left.is_some(), reply.status != 200, "{}", case["name"]);
    }
}
