// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `governance.policy_webhook_url`: what the policy engine does not clearly
//! allow reaches no session, whichever way it is sent.

#![cfg(test)]

mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use std::sync::{Arc, Mutex};

use axum::response::Response;
use provide_uterm::serverauth::verify_webhook_signature;
use provide_uterm::serverconfig::Secret;
use serde_json::{json, Value};
use server_admin_kit::{signed_by, Received, Receiver};
use server_support::{token, Reply, TestServer};
use server_ws_kit::{browser, eventually, hub, worker, Peer, Setup};

const SECRET: &str = "sesame"; // pragma: allowlist secret
const BLOCKED: &str = "Command blocked by fan-out policy";

/// The session `s` in a group, on a server that asks `policy`.
struct Fleet {
    server: TestServer,
    worker: Peer,
    group: String,
}

impl Fleet {
    async fn asking(policy: Option<String>) -> Self {
        let setup = Setup::new().config(|config| {
            config.governance.policy_webhook_url = policy;
            config.governance.policy_webhook_secret = Some(Secret::from(SECRET));
            config.governance.policy_webhook_timeout_s = 0.5;
        });
        let server = setup.start().await;
        let worker = worker(&server, "s").await;
        let body = json!({
            "name": "g", "worker_ids": ["s"], "quiesce_ms": 20, "max_response_ms": 100,
        });
        let admin = server.tokens.admin.clone();
        let reply = server.send("POST", "/api/fanout/groups", &admin, Some(&body));
        let group = reply.await.json()["group_id"].as_str().unwrap().to_owned();
        Self {
            server,
            worker,
            group,
        }
    }

    async fn post(&self, path: &str, token: &str, body: Value) -> Reply {
        self.server.send("POST", path, token, Some(&body)).await
    }

    /// Sends `data` to the group over REST and returns the result.
    async fn rest(&self, data: &str) -> Value {
        let path = format!("/api/fanout/groups/{}/send", self.group);
        let admin = &self.server.tokens.admin;
        let reply = self.post(&path, admin, json!({ "data": data })).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()
    }

    /// The same over a browser's connection.
    async fn socket(&self, data: &str) -> Value {
        let (mut browser, _) = browser(&self.server, "s", &self.server.tokens.admin).await;
        let send = json!({"type": "fanout_send", "group_id": self.group, "data": data});
        browser.send(send).await;
        let result = browser.until("fanout_result").await;
        browser.close().await;
        Value::Object(result)
    }

    /// What the session was given to type since the last time.
    async fn typed(&mut self) -> Vec<String> {
        let marker = json!({"type": "input", "data": "<marker>", "ts": 0});
        let hub = hub(&self.server);
        assert!(
            hub.send_worker("s", marker.as_object().unwrap(), None)
                .await
        );
        let mut typed = Vec::new();
        loop {
            let data = self.worker.until("term").await["data"].clone();
            match data.as_str().unwrap() {
                "<marker>" => return typed,
                data => typed.push(data.to_owned()),
            }
        }
    }

    async fn approve(&self, id: &str) -> Reply {
        let boss = token("boss", "admin", json!({}));
        let path = format!("/api/approvals/{id}/approve");
        self.server.send("POST", &path, &boss, None).await
    }
}

/// An answer the engine signed.
fn says(status: u16, body: String) -> Response {
    signed_by(SECRET, status, body)
}

async fn engine(status: u16, body: String) -> Receiver {
    Receiver::start(move |_| says(status, body.clone())).await
}

#[tokio::test]
async fn an_engine_that_says_yes_is_asked_first() {
    for yes in [json!({"action": "allow"}), json!({"allow": true})] {
        let mut engine = engine(200, yes.to_string()).await;
        let mut fleet = Fleet::asking(Some(engine.url("/policy"))).await;
        assert_eq!(fleet.rest("password=hunter2\n").await["error"], Value::Null);
        assert_eq!(fleet.typed().await, ["password=hunter2\n"]);
        let asked = engine.next().await;
        assert!(verify_webhook_signature(
            SECRET,
            asked.body.as_bytes(),
            asked.header("x-uterm-signature"),
            asked.header("x-uterm-timestamp"),
            hub(&fleet.server).clock().wall(),
        ));
        let question = asked.json();
        assert!(!asked.body.contains("hunter2"), "{}", asked.body);
        let keys: Vec<&String> = question.as_object().unwrap().keys().collect();
        let as_the_reference = [
            "worker_id",
            "client_id",
            "tenant_id",
            "session_tenant_id",
            "role",
            "command",
            "group_id",
            "metadata",
        ];
        assert_eq!(keys, as_the_reference);
        assert_eq!(question["worker_id"], format!("group:{}", fleet.group));
        assert_eq!(question["client_id"], "admin1");
        assert_eq!(question["role"], "admin");

        fleet.socket("ls\n").await;
        assert_eq!(fleet.typed().await, ["ls\n"]);
        assert_eq!(engine.next().await.json()["command"], "ls\n");
        fleet.server.stop().await;
    }
}

/// Neither way of sending, nor anything the engine could answer instead.
#[tokio::test]
async fn whatever_is_no_yes_is_a_no() {
    let endless = " ".repeat(2 << 20) + r#"{"allow": true}"#;
    for (status, answer) in [
        (200, r#"{"action": "deny"}"#.to_owned()),
        (200, r#"{"allow": "true"}"#.to_owned()),
        (200, r#"{"allow": 1}"#.to_owned()),
        (200, "[true]".to_owned()),
        (200, "true".to_owned()),
        (200, String::new()),
        (200, endless),
        (201, r#"{"allow": true}"#.to_owned()),
        (302, r#"{"allow": true}"#.to_owned()),
        (500, r#"{"allow": true}"#.to_owned()),
    ] {
        let shown: String = answer.chars().take(40).collect();
        let engine = engine(status, answer).await;
        let mut fleet = Fleet::asking(Some(engine.url("/"))).await;
        for result in [fleet.rest("ls\n").await, fleet.socket("ls\n").await] {
            assert_eq!(result["error"], BLOCKED, "{status} {shown}");
            assert_eq!(result["results"], json!([]));
        }
        assert_eq!(fleet.typed().await, Vec::<String>::new());
        fleet.server.stop().await;
    }
}

/// Whoever sits between the server and its engine can say yes, but not sign it.
#[tokio::test]
async fn a_yes_the_engine_did_not_sign_is_a_no() {
    let forged = |_: &Received| Response::new(r#"{"action": "allow"}"#.to_owned().into());
    let engine = Receiver::start(forged).await;
    let mut fleet = Fleet::asking(Some(engine.url("/"))).await;
    for result in [fleet.rest("ls\n").await, fleet.socket("ls\n").await] {
        assert_eq!(result["error"], BLOCKED);
    }
    assert_eq!(fleet.typed().await, Vec::<String>::new());
    fleet.server.stop().await;
}

#[tokio::test]
async fn an_engine_out_of_reach_refuses_everything() {
    // A port nobody listens on any more, and an address no webhook may have.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let metadata = "https://169.254.169.254/latest".to_owned();
    for url in [format!("http://127.0.0.1:{port}/policy"), metadata] {
        let mut fleet = Fleet::asking(Some(url)).await;
        assert_eq!(fleet.rest("ls\n").await["error"], BLOCKED);
        assert_eq!(fleet.socket("ls\n").await["error"], BLOCKED);
        let admin = fleet.server.tokens.admin.clone();
        let reply = fleet
            .post("/worker/s/hijack/acquire", &admin, json!({"lease_s": 60}))
            .await;
        let id = reply.json()["hijack_id"].as_str().unwrap().to_owned();
        let path = format!("/worker/s/hijack/{id}/send");
        let reply = fleet.post(&path, &admin, json!({"keys": "ls\r"})).await;
        assert_eq!(reply.status, 403, "{}", reply.body);
        assert_eq!(fleet.typed().await, Vec::<String>::new());
        fleet.server.stop().await;
    }
}

/// The reference allows everything then.
#[tokio::test]
async fn without_an_engine_commands_are_sent() {
    for unset in [None, Some(String::new())] {
        let mut fleet = Fleet::asking(unset).await;
        assert_eq!(fleet.rest("ls\n").await["error"], Value::Null);
        assert_eq!(fleet.socket("pwd\n").await["error"], Value::Null);
        assert_eq!(fleet.typed().await, ["ls\n", "pwd\n"]);
        fleet.server.stop().await;
    }
}

/// What an approval releases is judged by the policy of that moment.
#[tokio::test]
async fn an_approval_does_not_outlive_the_policy() {
    for (later, delivered) in [("hold", true), ("allow", true), ("deny", false)] {
        let answer = Arc::new(Mutex::new("hold"));
        let current = Arc::clone(&answer);
        let engine = Receiver::start(move |_: &Received| {
            says(200, json!({"action": *current.lock().unwrap()}).to_string())
        })
        .await;
        let mut fleet = Fleet::asking(Some(engine.url("/"))).await;
        let held = fleet.rest("reboot\n").await;
        assert_eq!(held["approval_required"], true, "{held}");
        assert_eq!(fleet.typed().await, Vec::<String>::new());
        *answer.lock().unwrap() = later;
        let reply = fleet.approve(held["approval_id"].as_str().unwrap()).await;
        assert_eq!(
            reply.status,
            if delivered { 200 } else { 409 },
            "{}",
            reply.body
        );
        let expected: &[&str] = if delivered { &["reboot\n"] } else { &[] };
        assert_eq!(fleet.typed().await, expected, "{later}");
        fleet.server.stop().await;
    }
}

/// What a browser types goes to the same engine, signed as well.
#[tokio::test]
async fn typing_is_judged_too() {
    let yes = r#"{"action": "allow"}"#;
    let no = r#"{"action": "deny"}"#;
    for (status, answer, delivered) in [(200, yes, true), (200, no, false), (503, yes, false)] {
        let mut engine = engine(status, answer.to_owned()).await;
        let mut fleet = Fleet::asking(Some(engine.url("/"))).await;
        let hello = json!({"type": "worker_hello", "input_mode": "open"});
        fleet.worker.send(hello).await;
        eventually("open mode", || hub(&fleet.server).is_input_open_mode("s")).await;
        let (mut typist, _) = browser(&fleet.server, "s", &fleet.server.tokens.admin).await;
        typist.send(json!({"type": "input", "data": "ls\r"})).await;
        let asked = engine.next().await;
        assert!(verify_webhook_signature(
            SECRET,
            asked.body.as_bytes(),
            asked.header("x-uterm-signature"),
            asked.header("x-uterm-timestamp"),
            hub(&fleet.server).clock().wall(),
        ));
        let question = asked.json();
        let asked = (&question["action"], &question["data"]);
        assert_eq!(asked, (&json!("input"), &json!("ls\r")));
        if delivered {
            assert_eq!(fleet.worker.until("term").await["data"], "ls\r");
        } else {
            assert!(typist.error().await.contains("blocked by policy"));
            assert_eq!(fleet.typed().await, Vec::<String>::new());
        }
        typist.close().await;
        fleet.server.stop().await;
    }
}
