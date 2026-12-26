// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a resume token gives its bearer, replayed from the reference.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use provide_uterm::controlplane::{bootstrap, Backend, Config, Engine};
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::ControlPlaneResumeStore;
use provide_uterm::serverauth::Principal;
use provide_uterm::serverconfig::SessionInputMode;
use provide_uterm::tunnel::{hash_token, MemStore, Store as _, TokenRecord};
use serde_json::{json, Map, Value};
use server_support::{golden, object, session, token, TestServer};
use server_ws_kit::{hub, worker, Object, Peer, Setup};

struct Scene {
    server: TestServer,
    links: Arc<MemStore>,
    /// How often the links of `s1` were replaced.
    rotated: usize,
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
    /// With an `engine`, that is where the resume tokens are kept.
    async fn new(mode: &Value, engine: Option<Arc<dyn Engine>>) -> Self {
        let links = Arc::new(MemStore::new());
        let mut setup = Setup::new().config(|config| {
            for (id, mode) in [("s1", mode), ("s2", &json!("open"))] {
                let mut configured = session(id, None, "public");
                configured.input_mode = if mode == "open" {
                    SessionInputMode::Open
                } else {
                    SessionInputMode::Hijack
                };
                config.sessions.push(configured);
            }
        });
        if let Some(engine) = engine {
            let store = ControlPlaneResumeStore::new(engine, new_real_clock());
            setup = setup.hub(|hub| hub.resume_store = Some(Arc::new(store)));
        }
        let tunnels = links.clone();
        let setup = setup.build(|builder| builder.tunnels(tunnels));
        let server = setup.start().await;
        let mut scene = Self {
            links,
            rotated: 0,
            worker: working(&server, mode).await,
            mode: mode.clone(),
            server,
            asked: 0,
            browsers: HashMap::new(),
            tokens: HashMap::new(),
        };
        scene.actions().await;
        scene.rotate();
        scene
    }

    fn rotate(&mut self) {
        self.rotated += 1;
        let hash = |kind: &str| hash_token(&format!("{kind}-{}", self.rotated));
        let record = TokenRecord {
            share_token_hash: hash("share"),
            control_token_hash: hash("control"),
            expires_at: f64::MAX,
            ..TokenRecord::default()
        };
        self.links.put_token("s1", record);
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
                let mut headers = Vec::new();
                if let Some(person) = text("person") {
                    let tenant = step.get("tenant");
                    let extra = tenant.map_or(json!({}), |of| json!({"tenant_id": of}));
                    let bearer = token(person, text("role").unwrap(), extra);
                    headers.push(("authorization", format!("Bearer {bearer}")));
                }
                if let Some(link) = text("link") {
                    let cookie = format!("uterm_tunnel_s1={link}-{}", self.rotated);
                    headers.push(("cookie", cookie));
                }
                let headers: Vec<_> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
                let socket = self.server.websocket_with(&path, &headers).await.unwrap();
                self.browsers.insert(browser.to_owned(), Peer::new(socket));
                assert_ne!(self.hello(browser).await, Value::Null);
            }
            "leave" => self.browsers.remove(browser).unwrap().close().await,
            "rotate" => self.rotate(),
            "recreate" => {
                let admin = &self.server.tokens.admin;
                let gone = self.server.send("DELETE", "/api/sessions/s1", admin, None);
                assert_eq!(gone.await.status, 200);
                Self::create(&self.server, "s1", &self.mode).await;
                self.rotate();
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
    assert_eq!(scenarios.len(), 36);
    for scenario in scenarios {
        println!("{}", scenario["name"]);
        let mut scene = Scene::new(&scenario["input_mode"], None).await;
        for step in scenario["steps"].as_array().unwrap() {
            println!("  {step}");
            scene.run(step.as_object().unwrap()).await;
        }
        scene.server.stop().await;
    }
}

fn engine(database: &Path) -> Arc<dyn Engine> {
    let engine = bootstrap::new(Config {
        backend: Backend::Sqlite,
        database_url: database.display().to_string(),
        ..Config::default()
    });
    engine.open().unwrap();
    engine.migrate().unwrap();
    engine
}

#[tokio::test]
async fn a_token_outlives_the_server_that_gave_it() {
    let golden = golden("resumerights");
    let restarts = golden["restarts"].as_array().unwrap();
    assert_eq!(restarts.len(), 4);
    for restart in restarts {
        println!("{}", restart["name"]);
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("plane.sqlite");
        let mut tokens = HashMap::new();
        let steps = restart["steps"].as_array().unwrap();
        for steps in steps.split(|step| step["do"] == "restart") {
            let engine = engine(&database);
            let kept = Arc::clone(&engine);
            let mut scene = Scene::new(&restart["input_mode"], Some(kept)).await;
            scene.tokens = tokens;
            for step in steps {
                println!("  {step}");
                scene.run(step.as_object().unwrap()).await;
            }
            tokens = scene.tokens;
            scene.server.stop().await;
            engine.close().unwrap();
        }
    }
}

#[test]
fn a_token_is_good_for_whom_it_was_given_to() {
    let golden = golden("resumerights");
    let rows = golden["holders"].as_array().unwrap();
    assert_eq!(rows.len(), 14);
    let holder = |who: &Value| {
        let text = |name: &str| who.get(name).and_then(Value::as_str);
        let own = text("subject").map(|subject| {
            let mut own = Principal::new(subject, []);
            own.tenant_id = text("tenant").map(str::to_owned);
            let issuer = who.get("issuer").map(|of| ("iss".to_owned(), of.clone()));
            own.claims = Map::from_iter(issuer);
            own
        });
        let principal = if text("link").is_some() {
            Principal::with_link(own, Principal::new("share:s1:operator", []))
        } else {
            own.unwrap()
        };
        principal.holder(text("link"))
    };
    for row in rows {
        let same = holder(&row["had"]) == holder(&row["shows"]);
        assert_eq!(json!(same), row["same"], "{row}");
    }
}
