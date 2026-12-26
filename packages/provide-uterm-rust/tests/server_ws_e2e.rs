// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whole sessions: a real worker bridge and real clients against the server,
//! the crate's own and, ignored by default, Python's.
//!
//! `cargo test --test server_ws_e2e -- --ignored` runs the latter; it needs
//! `uv` and the workspace's Python dependencies.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use provide_uterm::bridge::{
    BoxError, BoxFuture, BridgeConfig, Hijackable, InputMode, Session, TermBridge, Watch, Worker,
    DEFAULT_STEP_CHECKPOINTS,
};
use provide_uterm::client::{
    AcquireOptions, ControlWsClient, DialOptions, HijackClient, SendOptions,
};
use provide_uterm::fanout::FanOutGroup;
use serde_json::{json, Value};
use server_support::{object, within, TestServer, WORKER_TOKEN};
use server_ws_kit::{eventually, hub, Guard, Object, Setup};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// A terminal that echoes: what is typed is what is on its screen.
#[derive(Default)]
struct Echo {
    screen: Mutex<String>,
    watches: Mutex<Vec<Watch>>,
}

impl Session for Echo {
    fn add_watch(&self, watch: Watch) {
        lock(&self.watches).push(watch);
    }

    fn send<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move {
            lock(&self.screen).push_str(data);
            let state = self.snapshot().unwrap();
            for watch in lock(&self.watches).iter() {
                watch(&state, data.as_bytes());
            }
            Ok(())
        })
    }

    fn set_size(&self, _: u16, _: u16) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(async { Ok(()) })
    }

    fn snapshot(&self) -> Option<Object> {
        let screen = lock(&self.screen).clone();
        let hash = format!("{:x}", screen.len());
        Some(object(
            json!({"screen": screen, "cols": 80, "rows": 25, "screen_hash": hash}),
        ))
    }
}

#[derive(Default)]
struct EchoWorker {
    session: Arc<Echo>,
    gate: Hijackable,
}

impl Worker for EchoWorker {
    fn session(&self) -> Option<Arc<dyn Session>> {
        Some(Arc::<Echo>::clone(&self.session))
    }

    fn set_hijacked(&self, enabled: bool) -> BoxFuture<'_, Result<(), BoxError>> {
        self.gate.set_hijacked(enabled);
        Box::pin(async { Ok(()) })
    }

    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        self.gate.request_step(DEFAULT_STEP_CHECKPOINTS);
        Box::pin(async { Ok(()) })
    }
}

async fn dial(server: &TestServer, token: &str) -> ControlWsClient {
    let mut options = DialOptions::default();
    let bearer = format!("Bearer {token}").parse().unwrap();
    options.headers.insert("authorization", bearer);
    let url = format!("ws://{}/ws/browser/s/term", server.address);
    ControlWsClient::connect(&url, &options).await.unwrap()
}

/// Skips to the next frame that `fits`.
async fn until(browser: &ControlWsClient, fits: impl Fn(&Object) -> bool) -> Object {
    within(async {
        loop {
            let frame = browser.recv_frame().await.unwrap();
            if fits(&frame) {
                return frame;
            }
        }
    })
    .await
}

async fn next(browser: &ControlWsClient, kind: &str) -> Object {
    until(browser, |frame| frame["type"] == kind).await
}

async fn say(browser: &ControlWsClient, frame: Value) {
    browser.send_frame(&object(frame)).await.unwrap();
}

async fn echoed(browser: &ControlWsClient, text: &str) {
    let has = |frame: &Object, key: &str| {
        let value = frame.get(key).and_then(Value::as_str);
        value.is_some_and(|value| value.contains(text))
    };
    until(browser, |frame| has(frame, "data") || has(frame, "screen")).await;
}

/// A server that asks before `rm`, and a group of its one session.
async fn start() -> (TestServer, String) {
    let server = Setup::new()
        .hub(|hub| hub.policy_gate = Some(Arc::new(Guard)))
        .start()
        .await;
    let mut group = FanOutGroup::new("g", "one", vec!["s".to_owned()], 0.0);
    group.quiesce_ms = 100;
    group.max_response_ms = 3000;
    let fanout = &server.server.state().fanout;
    let id = fanout.create_group(group, "/admin1").unwrap();
    (server, id)
}

/// Approves the command that waits, as soon as one does.
async fn approve(server: &TestServer) {
    let hub = hub(server);
    within(async {
        while hub
            .resolve_approval("req-1", true, None, Some("boss"))
            .await
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

async fn over_rest(server: &TestServer, worker: &EchoWorker) {
    let api = HijackClient::builder(server.base_url.as_str())
        .bearer_token(server.tokens.admin.as_str())
        .build()
        .unwrap();
    let lease = api.acquire("s", &AcquireOptions::default()).await.unwrap();
    let id = lease["hijack_id"].as_str().unwrap();
    eventually("the pause", || worker.gate.is_hijacked()).await;
    let first = lease["lease_expires_at"].as_f64().unwrap();
    let longer = api.heartbeat("s", id, Some(600)).await.unwrap();
    assert!(longer["lease_expires_at"].as_f64().unwrap() > first + 400.0);
    api.step("s", id).await.unwrap();
    let stepped = || worker.gate.step_tokens() == DEFAULT_STEP_CHECKPOINTS;
    eventually("the step", stepped).await;
    let options = SendOptions::default();
    let sent = api.send("s", id, "over-rest\r", &options).await.unwrap();
    assert_eq!(sent["sent"], "over-rest\r");
    within(async {
        loop {
            let body = api.snapshot("s", id, None).await.unwrap();
            let screen = body["snapshot"].get("screen").and_then(Value::as_str);
            if screen.is_some_and(|screen| screen.contains("over-rest")) {
                break;
            }
        }
    })
    .await;
    let refused = api.acquire("s", &AcquireOptions::default()).await;
    assert_eq!(refused.unwrap_err().status(), Some(409));
    let refused = api.set_input_mode("s", "open").await;
    assert_eq!(refused.unwrap_err().status(), Some(409));
    api.release("s", id).await.unwrap();
    eventually("the end of the pause", || !worker.gate.is_hijacked()).await;
    let gone = api.heartbeat("s", id, None).await;
    assert_eq!(gone.unwrap_err().status(), Some(404));
}

async fn over_websockets(server: &TestServer, worker: &EchoWorker, group: &str) {
    let admin = dial(server, &server.tokens.admin).await;
    let hello = next(&admin, "hello").await;
    assert_eq!(hello["worker_online"], true);
    let roster = next(&admin, "presence_sync").await;
    assert_eq!(roster["users"].as_array().unwrap().len(), 1);
    next(&admin, "snapshot").await;
    let viewer = dial(server, &server.tokens.viewer).await;
    next(&viewer, "presence_sync").await;
    say(
        &viewer,
        json!({"type": "presence_update", "scroll_line": 7}),
    )
    .await;
    until(&admin, |frame| {
        frame["type"] == "presence_update" && frame.get("scroll_line") == Some(&json!(7))
    })
    .await;

    let is_mine = |frame: &Object| frame["type"] == "hijack_state" && frame["owner"] == "me";
    say(&admin, json!({"type": "hijack_request"})).await;
    until(&admin, is_mine).await;
    eventually("the pause", || worker.gate.is_hijacked()).await;
    say(&admin, json!({"type": "heartbeat"})).await;
    next(&admin, "heartbeat_ack").await;
    say(&admin, json!({"type": "input", "data": "over-ws\r"})).await;
    echoed(&admin, "over-ws").await;
    echoed(&viewer, "over-ws").await;
    say(&admin, json!({"type": "hijack_step"})).await;
    let stepped = || worker.gate.step_tokens() == DEFAULT_STEP_CHECKPOINTS;
    eventually("the step", stepped).await;

    // A command that has to wait, and what is typed meanwhile.
    say(&admin, json!({"type": "input", "data": "rm it\r"})).await;
    next(&admin, "approval_pending").await;
    say(&admin, json!({"type": "input", "data": "afterwards\r"})).await;
    approve(server).await;
    echoed(&viewer, "rm it").await;
    echoed(&viewer, "afterwards").await;

    // Gone and back again with the lease.
    admin.close(1000, "").await.unwrap();
    eventually("the end of the pause", || !worker.gate.is_hijacked()).await;
    let admin = dial(server, &server.tokens.admin).await;
    next(&admin, "hello").await;
    say(
        &admin,
        json!({"type": "resume", "token": hello["resume_token"]}),
    )
    .await;
    let resumed = next(&admin, "hello").await;
    assert_eq!(
        (&resumed["resumed"], &resumed["hijacked_by_me"]),
        (&json!(true), &json!(true))
    );
    eventually("the pause", || worker.gate.is_hijacked()).await;
    say(&admin, json!({"type": "hijack_release"})).await;
    eventually("the end of the pause", || !worker.gate.is_hijacked()).await;

    // Open to everybody who may type.
    let api = HijackClient::builder(server.base_url.as_str())
        .bearer_token(server.tokens.admin.as_str())
        .build()
        .unwrap();
    api.set_input_mode("s", "open").await.unwrap();
    until(&viewer, |frame| {
        frame.get("input_mode") == Some(&json!("open"))
    })
    .await;
    say(
        &viewer,
        json!({"type": "input", "data": "viewer was here\r"}),
    )
    .await;
    say(&viewer, json!({"type": "ping"})).await;
    next(&viewer, "pong").await;
    say(&admin, json!({"type": "input", "data": "in-the-open\r"})).await;
    echoed(&viewer, "in-the-open").await;
    let send = json!({"type": "fanout_send", "group_id": group, "data": "to-all"});
    say(&admin, send).await;
    let result = next(&admin, "fanout_result").await;
    assert_eq!(result["results"][0]["ok"], true);
    let echo = result["results"][0]["output_delta"].as_str().unwrap();
    assert!(echo.contains("to-all"), "{echo}");
    let screen = lock(&worker.session.screen).clone();
    assert!(!screen.contains("viewer was here"), "{screen}");

    api.disconnect_worker("s").await.unwrap();
    next(&viewer, "worker_disconnected").await;
    // The bridge comes back by itself.
    next(&viewer, "worker_connected").await;
    for browser in [admin, viewer] {
        browser.close(1000, "").await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rust_worker_and_client() {
    let (server, group) = start().await;
    let worker = Arc::new(EchoWorker::default());
    let mut config = BridgeConfig::new(
        Arc::<EchoWorker>::clone(&worker),
        "s",
        server.base_url.as_str(),
    );
    config.bearer_token = Some(WORKER_TOKEN.to_owned());
    config.input_mode = InputMode::Hijack;
    let bridge = TermBridge::new(config).unwrap();
    bridge.start().await.unwrap();
    let hub = hub(&server);
    eventually("the worker", || hub.has_worker_socket("s")).await;
    over_rest(&server, &worker).await;
    over_websockets(&server, &worker, &group).await;
    bridge.stop().await;
    eventually("its end", || !hub.has_worker_socket("s")).await;
    server.stop().await;
}

/// The same with the reference's own worker bridge and clients.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "runs the real Python worker and client; needs uv"]
async fn the_python_worker_and_client() {
    let (server, group) = start().await;
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // A home of its own: the reference keeps tokens and settings there. `uv`
    // itself needs the real one for its cache.
    let home = tempfile::tempdir().unwrap();
    let isolated = ["HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .map(|name| format!("{name}={}", home.path().display()));
    let token_file = home.path().join("dev_token");
    let mut command = tokio::process::Command::new("uv");
    command
        .args(["run", "--all-packages", "--all-extras", "env"])
        .args(isolated)
        .arg(format!("UTERM_DEV_TOKEN_PATH={}", token_file.display()))
        .arg("python")
        .arg(crate_dir.join("tests/server_ws_kit/interop.py"))
        .current_dir(crate_dir.join("../.."))
        .env("INTEROP_URL", &server.base_url)
        .env("INTEROP_WORKER_TOKEN", WORKER_TOKEN)
        .env("INTEROP_ADMIN_TOKEN", &server.tokens.admin)
        .env("INTEROP_VIEWER_TOKEN", &server.tokens.viewer)
        .env("INTEROP_GROUP", &group)
        .kill_on_drop(true);
    // Setting up its environment may take a while the first time.
    let running = tokio::time::timeout(Duration::from_secs(600), command.output());
    let approving = async {
        let hub = hub(&server);
        while hub
            .resolve_approval("req-1", true, None, Some("boss"))
            .await
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::future::pending::<()>().await;
    };
    let output = tokio::select! {
        output = running => output.unwrap().unwrap(),
        () = approving => unreachable!("never ends"),
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert!(
        output.status.success(),
        "{}\n{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    server.stop().await;
}
