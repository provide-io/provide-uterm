// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! People who come through an SSH gateway, beside what the corpus
//! `gatewaylogin` asks: the clock of the server, its worker and its pages.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use futures_util::SinkExt as _;
use provide_uterm::hub::{Clock as _, ManualClock};
use provide_uterm::server::encode_message;
use provide_uterm::serverauth::gateway_pass::{Door, GatewaySigner, PassToMake};
use provide_uterm::serverauth::ssh_key_text::parse_public_key;
use provide_uterm::serverconfig::{ConfigValue, GatewayConfig, UtermServerConfig};
use serde_json::{json, Value};
use server_support::{object, token, Reply, TestServer};
use server_ws_kit::{browser, eventually, hub, metric, worker, Peer, Setup};
use tokio_tungstenite::tungstenite::Message;

const AUDIENCE: &str = "https://uterm.example.com";
const ENDED: u16 = 4403;

/// The line of a key that nobody holds the private half of.
fn key_line() -> String {
    let mut blob = Vec::new();
    for part in [&b"ssh-ed25519"[..], &[7; 32]] {
        blob.extend(u32::try_from(part.len()).unwrap().to_be_bytes());
        blob.extend(part);
    }
    format!("ssh-ed25519 {}", BASE64_STANDARD.encode(blob))
}

fn fingerprint() -> String {
    parse_public_key(&key_line()).unwrap().fingerprint
}

/// A server with the gateway `office`, which may bring admins, the public
/// session `s`, and one key.
struct Lab {
    server: TestServer,
    signer: GatewaySigner,
    /// It stands still, a minute after the start.
    clock: Arc<ManualClock>,
}

impl Lab {
    async fn start(change: impl FnOnce(&mut UtermServerConfig)) -> Self {
        Self::of(Setup::new(), change).await
    }

    async fn of(setup: Setup, change: impl FnOnce(&mut UtermServerConfig)) -> Self {
        let signer = GatewaySigner::generate().unwrap();
        let gateway = json!({
            "id": "office", "public_key": signer.public_pem().unwrap(), "allow_admin": true,
        });
        let gateway = GatewayConfig::from_value(&ConfigValue::from(&gateway)).unwrap();
        let setup = setup.config(|config| {
            AUDIENCE.clone_into(&mut config.server.public_base_url);
            config.auth.gateways = vec![gateway];
            change(config);
        });
        let (setup, clock) = setup.manual_clock();
        let server = setup.start().await;
        clock.set_wall(clock.wall() + 60.0);
        Self {
            server,
            signer,
            clock,
        }
    }

    /// Registers the key for `subject`.
    async fn add(&self, subject: &str, role: &str) -> String {
        let token = token(subject, role, json!({}));
        let body = json!({"public_key": key_line(), "name": "laptop"});
        let path = "/api/ssh-keys";
        let added = self.server.send("POST", path, &token, Some(&body)).await;
        assert_eq!(added.status, 200, "{}", added.body);
        token
    }

    async fn remove(&self, token: &str) {
        let path = format!("/api/ssh-keys/{}", fingerprint().replace('/', "%2F"));
        let removed = self.server.send("DELETE", &path, token, None).await;
        assert_eq!(removed.status, 200, "{}", removed.body);
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn pass(&self, door: Door) -> String {
        let pass = PassToMake {
            gateway: "office",
            audience: AUDIENCE,
            door,
            fingerprint: &fingerprint(),
            address: "192.0.2.7",
            session_id: (door == Door::Open).then_some("s"),
        };
        self.signer
            .make_pass(&pass, self.clock.wall() as u64)
            .unwrap()
    }

    async fn ask(&self, method: &str, path: &str, door: Door) -> Reply {
        let pass = self.pass(door);
        let headers = [("authorization", pass.as_str())];
        self.server.raw(method, path, &headers, "").await
    }

    async fn open(&self) -> Peer {
        let pass = self.pass(Door::Open);
        let headers = [("authorization", pass.as_str())];
        let path = "/ws/browser/s/term";
        let socket = self.server.websocket_with(path, &headers).await.unwrap();
        let mut peer = Peer::new(socket);
        assert_eq!(peer.next().await["type"], "hello");
        peer
    }
}

#[tokio::test]
async fn a_lease_ends_with_the_key() {
    let lab = Lab::start(|_| {}).await;
    let root = lab.add("root", "admin").await;
    let mut worker = worker(&lab.server, "s").await;
    let (mut other, _) = browser(&lab.server, "s", &lab.server.tokens.viewer).await;
    let mut person = lab.open().await;
    person.send(json!({"type": "hijack_request"})).await;
    worker.action("pause").await;
    while other.until("hijack_state").await["hijacked"] == false {}

    lab.remove(&root).await;
    let reason = "this SSH key was removed".to_owned();
    assert_eq!(person.end().await, Some((ENDED, reason)));
    worker.action("resume").await;
    while other.until("hijack_state").await["hijacked"] == true {}
    let hub = hub(&lab.server);
    eventually("only the other to be left", || hub.browser_count("s") == 1).await;
    lab.server.stop().await;
}

/// Once a key is removed, nothing of its connection is read or sent.
#[tokio::test]
async fn what_a_removed_key_still_sends_is_not_read() {
    let lab = Lab::start(|_| {}).await;
    let alice = lab.add("alice", "operator").await;
    let mut worker = worker(&lab.server, "s").await;
    worker
        .send(json!({"type": "worker_hello", "input_mode": "open"}))
        .await;
    let operator = &lab.server.tokens.operator;
    let (mut other, _) = browser(&lab.server, "s", operator).await;
    let mut person = lab.open().await;
    person.heard().await;
    lab.remove(&alice).await;
    // The connection may be closed already.
    let input = encode_message(&object(json!({"type": "input", "data": "rm -rf ~\r"})));
    let _ = person.socket.send(Message::Text(input.into())).await;
    worker
        .send(json!({"type": "term", "data": "not for them"}))
        .await;
    other.until("term").await;
    let mut seen = Vec::new();
    let end = loop {
        match person.try_next().await {
            Ok(frame) => seen.push(frame),
            Err(end) => break end,
        }
    };
    assert_eq!(end.map(|(code, _)| code), Some(ENDED));
    assert!(seen.iter().all(|frame| frame["type"] != "term"), "{seen:?}");
    other.send(json!({"type": "input", "data": "ls\r"})).await;
    assert_eq!(worker.until("term").await["data"], "ls\r");
    lab.server.stop().await;
}

/// Nobody tells the server when a key ends by itself: it looks.
#[tokio::test]
async fn a_key_that_runs_out_ends_its_connection() {
    let lab = Lab::start(|_| {}).await;
    let root = token("root", "admin", json!({}));
    let body = json!({
        "public_key": key_line(), "name": "robot",
        "subject": "robot", "role": "operator", "expires_in_s": 60,
    });
    let path = "/api/ssh-keys";
    let added = lab.server.send("POST", path, &root, Some(&body)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let mut robot = lab.open().await;
    lab.clock.set_wall(lab.clock.wall() + 60.0);
    let reason = "this SSH key has expired".to_owned();
    assert_eq!(robot.end().await, Some((ENDED, reason)));
    lab.server.stop().await;
}

fn bootstrap(html: &str) -> Value {
    let start = "<script type='application/json' id='app-bootstrap'>";
    let (_, data) = html.split_once(start).unwrap();
    serde_json::from_str(data.split_once("</script>").unwrap().0).unwrap()
}

#[tokio::test]
async fn the_page_of_keys_loads_nothing_from_another_host() {
    let lab = Lab::start(|config| {
        "Lab".clone_into(&mut config.server.title);
        "https://cdn.example/xterm".clone_into(&mut config.ui.xterm_cdn);
        "https://cdn.example/font.css".clone_into(&mut config.ui.fonts_cdn);
    })
    .await;
    let token = &lab.server.tokens.viewer;
    let other = lab.server.get("/app/", token).await;
    assert!(other.body.contains("cdn.example"));
    let page = lab.server.get("/app/ssh-keys", token).await;
    assert_eq!(page.status, 200);
    let html = Some("text/html; charset=utf-8");
    assert_eq!(page.header("content-type"), html);
    assert!(!page.body.contains("//"), "{}", page.body);
    assert!(page.body.contains("<title>Lab</title>"));
    let want = json!({
        "page_kind": "ssh-keys", "title": "Lab", "app_path": "/app", "assets_path": "/_terminal",
    });
    assert_eq!(bootstrap(&page.body), want);
    let cookies = page.headers.iter().filter(|(name, _)| name == "set-cookie");
    let cookies: Vec<_> = cookies.map(|(_, value)| value.as_str()).collect();
    assert_eq!(
        cookies[..2],
        [
            "uterm_principal=view1; HttpOnly; Path=/; SameSite=lax",
            "uterm_surface=operator; HttpOnly; Path=/; SameSite=lax",
        ]
    );
    lab.server.stop().await;
}

/// A gateway names one address to everybody, wherever the pages are.
#[tokio::test]
async fn the_address_a_gateway_gives_leads_to_the_page() {
    for (app_path, page, location) in [
        ("/ui", "/ui/ssh-keys", "../ui/ssh-keys"),
        ("/", "/ssh-keys", "../ssh-keys"),
    ] {
        let lab = Lab::start(|config| app_path.clone_into(&mut config.ui.app_path)).await;
        let token = &lab.server.tokens.viewer;
        let moved = lab.server.get("/app/ssh-keys", token).await;
        let there = (moved.status, moved.header("location"));
        assert_eq!(there, (307, Some(location)));
        let shown = lab.server.get(page, token).await;
        let path = app_path.trim_end_matches('/');
        assert_eq!(bootstrap(&shown.body)["app_path"], path);
        for path in ["/app/ssh-keys", page] {
            assert_eq!(lab.server.get(path, "").await.status, 401);
        }
        lab.server.stop().await;
    }
}

#[tokio::test]
async fn a_server_without_gateways_has_nothing_of_it() {
    let lab = Lab::start(|config| config.auth.gateways.clear()).await;
    let token = &lab.server.tokens.admin;
    for path in ["/app/ssh-keys", "/api/ssh-keys", "/api/gateway/sessions"] {
        assert_eq!(lab.server.get(path, token).await.status, 404, "{path}");
    }
    let kept = lab.server.get("/api/durability/capabilities", token).await;
    assert!(!kept.body.contains("ssh_keys"));
    lab.server.stop().await;
}

/// Whoever brings a pass is judged by it alone, also where anybody may go.
#[tokio::test]
async fn test_mode_is_no_way_around_a_pass() {
    let setup = Setup::new().build(|builder| builder.test_mode(true));
    let lab = Lab::of(setup, |_| {}).await;
    let pass = lab.pass(Door::Open);
    let path = "/ws/browser/s/term";
    let headers = [("authorization", pass.as_str())];
    let refused = lab.server.websocket_with(path, &headers).await;
    let (status, body) = refused.unwrap_err();
    assert_eq!(status, 401);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body, json!({"detail": "authentication required"}));
    // Without one anybody is let in there.
    assert!(lab.server.websocket_with(path, &[]).await.is_ok());
    lab.server.stop().await;
}

/// Each gateway may ask a hundred times a second.
#[tokio::test]
async fn a_gateway_that_asks_too_often_is_told_so() {
    // Time stands still, so nothing is given back.
    let lab = Lab::start(|_| {}).await;
    let path = "/api/gateway/key";
    for _ in 0..100 {
        assert_eq!(lab.ask("POST", path, Door::Key).await.status, 200);
    }
    let answer = lab.ask("POST", path, Door::Key).await;
    assert_eq!(answer.status, 429);
    assert_eq!(answer.json(), json!({"detail": "too many requests"}));
    let failures = metric(&lab.server, "auth_failures_http_total");
    assert_eq!(failures, 1);
    let now = lab.clock.monotonic();
    lab.clock.set_monotonic(now + 1.0);
    assert_eq!(lab.ask("POST", path, Door::Key).await.status, 200);
    lab.server.stop().await;
}
