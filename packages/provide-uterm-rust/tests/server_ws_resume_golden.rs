// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a resume token gives its bearer, replayed from the reference.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::collections::HashMap;

use serde_json::{json, Map, Value};
use server_support::{golden, object, token, TestServer};
use server_ws_kit::{hub, worker, Object, Peer, Setup};

struct Scene {
    server: TestServer,
    mode: Value,
    worker: Peer,
    asked: usize,
    browsers: HashMap<String, Peer>,
    tokens: HashMap<String, Value>,
}

/// The worker of `s1`, which says how it takes input.
async fn working(server: &TestServer, mode: &Value) -> Peer {
    let mut worker = worker(server, "s1").await;
    let hello = json!({"type": "worker_hello", "input_mode": mode});
    worker.send(hello).await;
    worker
}

impl Scene {
    async fn new(mode: &Value) -> Self {
        let server = Setup::new().start().await;
        for (id, mode) in [("s1", mode), ("s2", &json!("open"))] {
            Self::create(&server, id, mode).await;
        }
        let mut scene = Self {
            worker: working(&server, mode).await,
            mode: mode.clone(),
            server,
            asked: 0,
            browsers: HashMap::new(),
            tokens: HashMap::new(),
        };
        scene.actions().await;
        scene
    }

    async fn create(server: &TestServer, id: &str, mode: &Value) {
        let body = json!({"session_id": id, "connector_type": "shell", "auto_start": false,
                          "input_mode": mode, "visibility": "public"});
        let admin = &server.tokens.admin;
        let made = server.send("POST", "/api/sessions", admin, Some(&body));
        let made = made.await;
        assert_eq!(made.status, 200, "{}", made.body);
    }

    /// The control actions the worker was sent, up to a marker of our own.
    async fn actions(&mut self) -> Vec<String> {
        self.asked += 1;
        let marker = format!("marker {}", self.asked);
        let frame = object(json!({"type": "control", "action": marker}));
        assert!(hub(&self.server).send_worker("s1", &frame, None).await);
        let mut seen = Vec::new();
        loop {
            let frame = self.worker.until("control").await;
            let action = frame["action"].as_str().unwrap();
            if action == marker {
                return seen;
            }
            seen.push(action.to_owned());
        }
    }

    /// What the hello to `browser` says, if it got one.
    async fn hello(&mut self, browser: &str) -> Value {
        let heard = self.browsers.get_mut(browser).unwrap().heard().await;
        let hello = heard.into_iter().find(|frame| frame["type"] == "hello");
        let Some(hello) = hello else {
            return Value::Null;
        };
        let token = hello["resume_token"].clone();
        self.tokens.insert(browser.to_owned(), token);
        let told = ["role", "can_hijack", "hijacked", "hijacked_by_me"];
        let told = told.map(|name| (name.to_owned(), hello[name].clone()));
        Value::Object(Map::from_iter(told))
    }

    async fn run(&mut self, step: &Object) {
        let text = |name: &str| step.get(name).and_then(Value::as_str);
        let browser = text("browser").unwrap_or_default();
        let mut ask = None;
        match text("do").unwrap() {
            "connect" => {
                let path = format!("/ws/browser/{}/term", text("session").unwrap_or("s1"));
                let bearer = token(browser, text("role").unwrap(), json!({}));
                let socket = self.server.websocket(&path, &bearer).await.unwrap();
                self.browsers.insert(browser.to_owned(), Peer::new(socket));
                assert_ne!(self.hello(browser).await, Value::Null);
            }
            "leave" => self.browsers.remove(browser).unwrap().close().await,
            "recreate" => {
                let admin = &self.server.tokens.admin;
                let gone = self.server.send("DELETE", "/api/sessions/s1", admin, None);
                assert_eq!(gone.await.status, 200);
                Self::create(&self.server, "s1", &self.mode).await;
                self.worker = working(&self.server, &self.mode).await;
            }
            "resume" => {
                let own = step.get("token");
                let token = own.unwrap_or_else(|| &self.tokens[text("token_of").unwrap()]);
                let frame = json!({"type": "resume", "token": token});
                self.browsers.get_mut(browser).unwrap().send(frame).await;
                assert_eq!(self.hello(browser).await, step["answer"]);
            }
            "hijack" => ask = Some("hijack_request"),
            "release" => ask = Some("hijack_release"),
            other => panic!("no step {other:?}"),
        }
        if let Some(ask) = ask {
            let peer = self.browsers.get_mut(browser).unwrap();
            peer.send(json!({"type": ask})).await;
            peer.heard().await;
        }
        assert_eq!(json!(self.actions().await), step["worker"]);
    }
}

#[tokio::test]
async fn a_token_gives_what_it_does_in_the_reference() {
    let golden = golden("resumerights");
    let scenarios = golden["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 24);
    for scenario in scenarios {
        println!("{}", scenario["name"]);
        let mut scene = Scene::new(&scenario["input_mode"]).await;
        for step in scenario["steps"].as_array().unwrap() {
            println!("  {step}");
            scene.run(step.as_object().unwrap()).await;
        }
        scene.server.stop().await;
    }
}
