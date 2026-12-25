// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Session webhooks: their routes, and what is delivered where (Go
//! `server_webhooks_test.go`, `server_egress_webhook_test.go`; the cases of
//! `conformance/EGRESS_GUARD.md` section 6).

#![cfg(test)]

mod server_admin_kit;
mod server_support;

use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use axum::response::Response;
use provide_uterm::hub::{ManualClock, TermHub};
use provide_uterm::server::{
    AppState, MemoryRegistry, Metrics, ServerBuilder, ServerCore, SessionRegistry as _,
    WebhookManager as _, WebhookOptions, WebhookRegistry, WebhookRequest,
};
use provide_uterm::serverauth::{
    validate_startup, verify_webhook_signature, DevIdpOptions, Egress, Resolver,
};
use provide_uterm::serverconfig::{Secret, UtermServerConfig};
use provide_uterm::tunnel::{MemStore, Store as _, TokenRecord};
use serde_json::{json, Value};
use server_admin_kit::{clock, status, until, Names, Receiver};
use server_support::{config, golden, object, padded_answer, session, Reply, TestServer};

const NOW: f64 = 1_700_000_000.123_456;

struct Rig {
    server: TestServer,
    hub: TermHub,
    metrics: Arc<Metrics>,
    tunnels: Arc<MemStore>,
    clock: Arc<ManualClock>,
    webhooks: Arc<WebhookRegistry>,
}

/// A server whose webhooks run on a clock of their own.
async fn rig(mut config: UtermServerConfig, resolver: Arc<dyn Resolver>) -> Rig {
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, provide_uterm::hub::new_real_clock(), |_| {}).unwrap();
    let (hub, metrics) = (core.hub.clone(), core.metrics.clone());
    let tunnels = Arc::new(MemStore::new());
    let (clock, shared) = clock(NOW);
    let mut timed = core.clone();
    timed.clock = shared;
    let options = WebhookOptions {
        egress: Egress::direct(resolver),
        ..WebhookOptions::for_server(&config, &timed, tunnels.clone())
    };
    let webhooks = Arc::new(WebhookRegistry::new(hub.clone(), options));
    let registry = Arc::new(MemoryRegistry::new());
    let server = ServerBuilder::new(config, core, registry.clone())
        .webhooks(webhooks.clone())
        .tunnels(tunnels.clone())
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    server.add_session("demo", Some("oper1"), "public");
    server.add_session("other", Some("oper1"), "public");
    Rig {
        server,
        hub,
        metrics,
        tunnels,
        clock,
        webhooks,
    }
}

impl Rig {
    async fn register(&self, body: &Value) -> Reply {
        let token = &self.server.tokens.operator;
        let path = "/api/sessions/demo/webhooks";
        self.server.send("POST", path, token, Some(body)).await
    }

    /// Registers one that must be accepted, returning its id.
    async fn hook(&self, body: Value) -> String {
        let reply = self.register(&body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["webhook_id"].as_str().unwrap().to_owned()
    }

    fn publish(&self, event: Value) {
        self.hub
            .event_bus()
            .unwrap()
            .enqueue("demo", &object(event));
    }

    async fn counted(&self, metric: &str, count: u64) {
        until(|| self.metrics.get(metric) >= count).await;
        assert_eq!(self.metrics.get(metric), count, "{metric}");
    }

    fn share_until(&self, expires_at: f64) {
        let record = TokenRecord {
            worker_token_hash: "w".to_owned(),
            share_token_hash: "s".to_owned(),
            control_token_hash: "c".to_owned(),
            created_at: NOW,
            expires_at,
            issued_ip: None,
            tunnel_type: "terminal".to_owned(),
            share_page: "session".to_owned(),
        };
        self.tunnels.put_token("demo", record);
    }
}

fn detail(message: &str) -> Value {
    json!({"detail": message})
}

/// Go `TestWebhookRegistryLifecycle`.
#[tokio::test]
async fn webhooks_are_registered_listed_and_removed() {
    let rig = rig(config(), Names::of(&[])).await;
    let token = &rig.server.tokens.operator;
    let body = json!({
        "url": "https://93.184.216.34/hook", "event_types": ["snapshot", "resize", "snapshot"],
        "pattern": "\\$ $", "secret": "sesame", // pragma: allowlist secret
    });
    let made = rig.register(&body).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let id = made.json()["webhook_id"].as_str().unwrap().to_owned();
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut document = json!({
        "webhook_id": id, "session_id": "demo", "url": "https://93.184.216.34/hook",
        "event_types": ["snapshot", "resize"], "pattern": "\\$ $",
    });
    assert_eq!(made.json(), document);
    let bare = rig.hook(json!({"url": "http://93.184.216.34"})).await;

    let path = "/api/sessions/demo/webhooks";
    let listed = rig.server.get(path, token).await;
    assert!(!listed.body.contains("sesame"));
    let listed = listed.json();
    assert_eq!(listed["webhooks"][0], document);
    document = json!({
        "webhook_id": bare, "session_id": "demo", "url": "http://93.184.216.34",
        "event_types": null, "pattern": null,
    });
    assert_eq!(listed["webhooks"][1], document);
    let elsewhere = rig.server.get("/api/sessions/other/webhooks", token).await;
    assert_eq!(elsewhere.json(), json!({"webhooks": []}));

    // Not through another session, even one of the same owner.
    let wrong = format!("/api/sessions/other/webhooks/{id}");
    let reply = rig.server.send("DELETE", &wrong, token, None).await;
    assert_eq!(reply.status, 404);
    assert_eq!(reply.json(), detail(&format!("unknown webhook: {id}")));
    let right = format!("{path}/{id}");
    let reply = rig.server.send("DELETE", &right, token, None).await;
    assert_eq!(reply.json(), json!({"ok": true, "webhook_id": id}));
    let reply = rig.server.send("DELETE", &right, token, None).await;
    assert_eq!(reply.status, 404);
    rig.server.stop().await;
}

/// Nobody who lists a webhook is told what its endpoint is called with.
#[tokio::test]
async fn an_endpoints_credentials_are_used_and_not_shown() {
    let mut receiver = Receiver::start(|_| status(204)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let port = receiver.port;
    let url = format!("http://ops:hunter2@127.0.0.1:{port}/hook?key=hunter2"); // pragma: allowlist secret
    let made = rig.register(&json!({"url": url})).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let shown = format!("http://***@127.0.0.1:{port}/hook?***");
    assert_eq!(made.json()["url"], shown);
    let path = "/api/sessions/demo/webhooks";
    let listed = rig.server.get(path, &rig.server.tokens.operator).await;
    assert_eq!(listed.json()["webhooks"][0]["url"], shown);
    rig.publish(json!({"type": "snapshot", "data": {}}));
    let received = receiver.next().await;
    assert_eq!(received.target, "/hook?key=hunter2");
    // `ops:hunter2`
    let sent = received.header("authorization");
    assert_eq!(sent, Some("Basic b3BzOmh1bnRlcjI=")); // pragma: allowlist secret
    rig.server.stop().await;
}

/// Go `TestWebhookRegistryRejectsBadInput`; the messages are Python's.
#[tokio::test]
async fn what_a_webhook_needs() {
    let rig = rig(config(), Names::of(&[])).await;
    let url = "https://93.184.216.34/";
    for (body, message) in [
        (json!({}), "url is required"),
        (json!({"url": ""}), "url is required"),
        (json!({"url": 7}), "url is required"),
        (
            json!({"url": "ftp://x/"}),
            "webhook url must use http or https",
        ),
        (
            json!({"url": "nonsense"}),
            "webhook url must use http or https",
        ),
        (json!({"url": "http://"}), "webhook url must include a host"),
        (
            json!({"url": "http:///x"}),
            "webhook url must include a host",
        ),
        (
            json!({"url": "http:example.com"}),
            "webhook url must include a host",
        ),
        (json!({"url": "http://[::1"}), "webhook url is invalid"),
        (
            json!({"url": url, "event_types": "snapshot"}),
            "event_types must be a list",
        ),
        (
            json!({"url": url, "event_types": [7]}),
            "event_types must be a list of strings",
        ),
        (
            json!({"url": url, "event_types": []}),
            "event_types must not be empty",
        ),
        (
            json!({"url": url, "pattern": 7}),
            "webhook pattern must be a string",
        ),
        (
            json!({"url": url, "pattern": "("}),
            "webhook pattern is not a valid regex",
        ),
        (
            json!({"url": url, "pattern": "(a+)+$"}),
            "webhook pattern is not a valid regex",
        ),
        (json!({"url": url, "secret": 7}), "secret must be a string"),
    ] {
        let reply = rig.register(&body).await;
        assert_eq!(
            (reply.status, reply.json()),
            (422, detail(message)),
            "{body}"
        );
    }
    assert!(rig.webhooks.list("demo").is_empty());
    // A session has at most a hundred.
    for _ in 0..100 {
        rig.hook(json!({"url": url})).await;
    }
    assert_eq!(rig.register(&json!({"url": url})).await.status, 422);
    rig.server.stop().await;
}

/// The bytes are `json.dumps(payload)` and the headers what the reference
/// signs them with. Go `TestWebhookDeliverySignsAndPosts` and
/// `TestWebhookPostSignatureUsesFullTimestampPrecision`.
#[tokio::test]
async fn a_delivery_is_signed_over_its_exact_bytes() {
    let mut receiver = Receiver::start(|_| status(204)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let secret = "sesame"; // pragma: allowlist secret
    let id = rig
        .hook(json!({"url": receiver.url("/hook?a=1"), "secret": secret}))
        .await;
    rig.publish(json!({"type": "snapshot", "data": {"screen": "x\u{e9}"}}));
    let got = receiver.next().await;
    assert_eq!(
        (got.method.as_str(), got.target.as_str()),
        ("POST", "/hook?a=1")
    );
    assert_eq!(got.header("content-type"), Some("application/json"));
    let expected = format!(
        "{{\"webhook_id\": \"{id}\", \"session_id\": \"demo\", \"event\": {{\"worker_id\": \"demo\", \"type\": \"snapshot\", \
         \"data\": {{\"screen\": \"x\\u00e9\"}}}}, \"timestamp\": 1700000000.123456}}"
    );
    assert_eq!(got.body, expected);
    let timestamp = got.header("x-uterm-timestamp").unwrap();
    assert_eq!(timestamp, "1700000000.123456");
    let signature = got.header("x-uterm-signature").unwrap();
    assert!(verify_webhook_signature(
        secret,
        got.body.as_bytes(),
        Some(signature),
        Some(timestamp),
        NOW
    ));

    let unsigned = Receiver::start(|_| status(200)).await;
    let mut unsigned = unsigned;
    rig.hook(json!({"url": unsigned.url("/"), "secret": ""}))
        .await;
    rig.publish(json!({"type": "x"}));
    let got = unsigned.next().await;
    assert_eq!(got.header("x-uterm-signature"), None);
    assert_eq!(got.header("x-uterm-timestamp"), None);
    rig.server.stop().await;
}

/// A trace goes on from whoever registered a webhook to whoever it reaches.
#[tokio::test]
async fn a_delivery_belongs_to_the_trace_it_was_asked_for_in() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let trace = format!("00-{}-{}-01", "4b".repeat(16), "c7".repeat(8));
    let zeros = format!("00-{}-{}-01", "0".repeat(32), "0".repeat(16));
    let (trace, zeros) = (trace.as_str(), zeros.as_str());
    let bearer = format!("Bearer {}", rig.server.tokens.operator);
    for (sent, delivered) in [
        (Some(trace), Some(trace)),
        // What is no trace is not made one, and none lasts past its request.
        (Some(zeros), None),
        (Some("00-short-1-01"), None),
        (None, None),
    ] {
        let mut headers = vec![
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json"),
        ];
        headers.extend(sent.map(|sent| ("traceparent", sent)));
        let body = json!({"url": receiver.url("/")}).to_string();
        let path = "/api/sessions/demo/webhooks";
        let reply = rig.server.raw("POST", path, &headers, &body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        // Again and again, not only the first time.
        for _ in 0..2 {
            rig.publish(json!({"type": "x"}));
            let got = receiver.next().await;
            assert_eq!(got.header("traceparent"), delivered, "{sent:?}");
        }
        let id = reply.json()["webhook_id"].as_str().unwrap().to_owned();
        assert!(rig.webhooks.unregister(&id).await);
    }
    rig.server.stop().await;
}

/// Go `TestWebhookDeliveryPatternFiltersEvents`.
#[tokio::test]
async fn only_what_was_asked_for_is_delivered() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let url = receiver.url("/");
    rig.hook(json!({"url": url, "event_types": ["snapshot"], "pattern": "ready"}))
        .await;
    rig.publish(json!({"type": "resize"}));
    rig.publish(json!({"type": "snapshot", "data": {"screen": "wait"}}));
    rig.publish(json!({"type": "snapshot", "data": {"screen": "ready"}}));
    let got = receiver.next().await.json();
    assert_eq!(got["event"]["data"]["screen"], "ready");
    assert!(receiver.is_quiet());
    rig.server.stop().await;
}

/// Go `TestWebhookDeliveryRetriesThenGivesUp` and
/// `TestWebhookDeliveryUnreachableDestinationIsRetried`.
#[tokio::test]
async fn a_failed_delivery_is_tried_four_times() {
    let mut receiver = Receiver::start(|_| status(300)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let id = rig.hook(json!({"url": receiver.url("/")})).await;
    rig.publish(json!({"type": "x"}));
    let first = receiver.next().await;
    for _ in 0..3 {
        assert_eq!(receiver.next().await.body, first.body);
    }
    rig.counted("webhook_delivery_giving_up_total", 1).await;
    assert_eq!(rig.metrics.get("webhook_delivery_failed_total"), 4);
    assert_eq!(rig.clock.sleeps(), [0.5, 1.0, 2.0]);
    assert!(receiver.is_quiet());
    assert!(rig.webhooks.get(&id).is_some(), "it may work next time");

    // Nobody listens: not counted as an answer.
    let port = receiver.port;
    drop(receiver);
    until(|| std::net::TcpStream::connect(("127.0.0.1", port)).is_err()).await;
    rig.publish(json!({"type": "x"}));
    rig.counted("webhook_delivery_giving_up_total", 2).await;
    assert_eq!(rig.metrics.get("webhook_delivery_failed_total"), 4);
    rig.server.stop().await;
}

/// A receiver that recovers gets the event once more and no further.
#[tokio::test]
async fn a_retry_ends_with_the_first_success() {
    let code = AtomicU16::new(500);
    let answer = move |_: &server_admin_kit::Received| status(code.swap(299, Ordering::SeqCst));
    let mut receiver = Receiver::start(answer).await;
    let rig = rig(config(), Names::of(&[])).await;
    rig.hook(json!({"url": receiver.url("/")})).await;
    rig.publish(json!({"type": "one"}));
    rig.publish(json!({"type": "two"}));
    let types = [
        receiver.next().await.json()["event"]["type"].clone(),
        receiver.next().await.json()["event"]["type"].clone(),
        receiver.next().await.json()["event"]["type"].clone(),
    ];
    assert_eq!(types, ["one", "one", "two"]);
    assert_eq!(rig.metrics.get("webhook_delivery_giving_up_total"), 0);
    rig.server.stop().await;
}

/// What the receiver says is not read, however long it is: the event is not
/// sent again.
#[tokio::test]
async fn an_answers_status_is_all_that_counts() {
    let corpus = golden("webhookanswers")["answer_limit"].clone();
    let rows = corpus.as_array().unwrap().iter();
    let rows: Vec<_> = rows
        .filter(|row| row["webhook"] == "session_webhook")
        .collect();
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(row["taken"], true);
        let text = padded_answer(row);
        let answer = move |_: &server_admin_kit::Received| Response::new(text.clone().into());
        let mut receiver = Receiver::start(answer).await;
        let rig = rig(config(), Names::of(&[])).await;
        rig.hook(json!({"url": receiver.url("/")})).await;
        for kind in ["one", "two"] {
            rig.publish(json!({"type": kind}));
            assert_eq!(receiver.next().await.json()["event"]["type"], kind);
        }
        rig.server.stop().await;
    }
}

/// The Go client follows them, which leads past the guard.
#[tokio::test]
async fn a_redirect_is_not_followed() {
    let mut inside = Receiver::start(|_| status(200)).await;
    let location = inside.url("/latest/meta-data/");
    let receiver = Receiver::start(move |_| {
        let mut response: Response = status(307);
        let location = location.parse().unwrap();
        response.headers_mut().insert("location", location);
        response
    })
    .await;
    let rig = rig(config(), Names::of(&[])).await;
    rig.hook(json!({"url": receiver.url("/")})).await;
    rig.publish(json!({"type": "x"}));
    rig.counted("webhook_delivery_giving_up_total", 1).await;
    assert!(inside.is_quiet());
    rig.server.stop().await;
}

/// Answers its names in turn, as a hostile name server does.
struct Turncoat(AtomicUsize);

#[async_trait]
impl Resolver for Turncoat {
    async fn resolve(&self, _: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
        // The two checks of a registration and that of the delivery.
        let asked = self.0.fetch_add(1, Ordering::SeqCst);
        let answer = if asked < 3 {
            "127.0.0.1"
        } else {
            "169.254.169.254"
        };
        Ok(vec![answer.parse().unwrap()])
    }
}

/// The reference and Go check a name and then let the HTTP client resolve it
/// again.
#[tokio::test]
async fn the_address_checked_is_the_one_connected_to() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let names = Arc::new(Turncoat(AtomicUsize::new(0)));
    let rig = rig(config(), names.clone()).await;
    let url = format!("http://rebind.example:{}/", receiver.port);
    rig.hook(json!({"url": url})).await;
    rig.publish(json!({"type": "x"}));
    let got = receiver.next().await;
    let host = format!("rebind.example:{}", receiver.port);
    assert_eq!(got.header("host"), Some(host.as_str()));
    assert_eq!(names.0.load(Ordering::SeqCst), 3, "asked once per delivery");
    rig.publish(json!({"type": "x"}));
    rig.counted("webhook_delivery_blocked_total", 1).await;
    assert!(receiver.is_quiet());
    rig.server.stop().await;
}

/// Go `TestWebhookDeliveryAutoUnregistersAfterRepeatedGuardBlocks` and
/// `TestWebhookDeliveryGuardPassClearsTheBlockCount`.
#[tokio::test]
async fn three_refusals_in_a_row_end_a_webhook() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let names = Names::of(&[("hook.example", &["127.0.0.1"])]);
    let rig = rig(config(), names.clone()).await;
    let url = format!("http://hook.example:{}/", receiver.port);
    let id = rig.hook(json!({"url": url})).await;
    let blocked = "webhook_delivery_blocked_total";

    names.set("hook.example", &["127.0.0.1", "10.0.0.1"]);
    rig.publish(json!({"type": "x"}));
    rig.publish(json!({"type": "x"}));
    rig.counted(blocked, 2).await;
    names.set("hook.example", &["127.0.0.1"]);
    rig.publish(json!({"type": "x"}));
    receiver.next().await;
    names.set("hook.example", &[]);
    rig.publish(json!({"type": "x"}));
    rig.publish(json!({"type": "x"}));
    rig.counted(blocked, 4).await;
    assert!(rig.webhooks.get(&id).is_some());
    rig.publish(json!({"type": "x"}));
    rig.counted("webhook_auto_unregistered_total", 1).await;
    until(|| rig.webhooks.get(&id).is_none()).await;
    assert_eq!(rig.metrics.get(blocked), 5);
    until(|| rig.hub.event_bus().unwrap().subscriber_count("demo") == 0).await;
    rig.server.stop().await;
}

/// Section 4 of the contract: refused at delivery while the session is
/// shared, counted apart, and never held against the webhook.
#[tokio::test]
async fn loopback_is_closed_to_a_shared_session() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let rig = rig(config(), Names::of(&[])).await;
    rig.share_until(NOW + 60.0);
    // Registering is fine all the same.
    let id = rig.hook(json!({"url": receiver.url("/")})).await;
    for _ in 0..5 {
        rig.publish(json!({"type": "x"}));
    }
    rig.counted("webhook_delivery_blocked_tunnel_total", 5)
        .await;
    assert_eq!(rig.metrics.get("webhook_delivery_blocked_total"), 0);
    assert!(rig.webhooks.get(&id).is_some() && receiver.is_quiet());

    // One that ends now has ended, though nobody has swept it up.
    rig.clock.set_wall(NOW + 60.0);
    rig.publish(json!({"type": "after"}));
    assert_eq!(receiver.next().await.json()["event"]["type"], "after");
    rig.tunnels.delete_token("demo");
    rig.publish(json!({"type": "never"}));
    receiver.next().await;
    rig.server.stop().await;
}

/// Go `TestWebhookDeliveryLoopStopsOnWorkerDisconnect`, and what ends one
/// besides.
#[tokio::test]
async fn deliveries_end_with_the_webhook_and_with_the_server() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let url = json!({"url": receiver.url("/")});
    let id = rig.hook(url.clone()).await;
    assert!(rig.webhooks.unregister(&id).await);
    assert!(!rig.webhooks.unregister(&id).await);
    let bus = rig.hub.event_bus().unwrap().clone();
    assert_eq!(bus.subscriber_count("demo"), 0);

    let id = rig.hook(url.clone()).await;
    bus.close_worker("demo");
    rig.publish(json!({"type": "x"}));
    assert!(rig.webhooks.get(&id).is_some());
    rig.hook(url.clone()).await;
    rig.webhooks.shutdown().await;
    assert_eq!(bus.subscriber_count("demo"), 0);
    assert!(rig.webhooks.list("demo").is_empty());

    rig.hook(url).await;
    rig.server.stop().await;
    bus.enqueue("demo", &object(json!({"type": "x"})));
    assert_eq!(bus.subscriber_count("demo"), 0);
    assert!(receiver.is_quiet());
}

/// Whoever has the id next is somebody else, whose output is none of the last
/// owner's business.
#[tokio::test]
async fn webhooks_end_with_their_session() {
    let mut receiver = Receiver::start(|_| status(200)).await;
    let rig = rig(config(), Names::of(&[])).await;
    let (admin, oper) = (&rig.server.tokens.admin, &rig.server.tokens.operator);
    let url = json!({"url": receiver.url("/")});
    let path = "/api/sessions/other/webhooks";
    let kept = rig.server.send("POST", path, oper, Some(&url)).await;
    assert_eq!(kept.status, 200, "{}", kept.body);
    rig.server.registry.start("other").await.unwrap();
    let stopped = json!({"filter": {"state": "stopped"}});
    for (deletion, body) in [
        ("/api/sessions/demo", None),
        ("/api/sessions", Some(&stopped)),
    ] {
        rig.hook(url.clone()).await;
        let reply = rig.server.send("DELETE", deletion, admin, body).await;
        assert_eq!(reply.status, 200, "{deletion}: {}", reply.body);
        let bus = rig.hub.event_bus().unwrap();
        assert_eq!(bus.subscriber_count("demo"), 0, "{deletion}");
        rig.server.add_session("demo", Some("oper1"), "public");
        rig.publish(json!({"type": "term", "data": {"data": "of another"}}));
        let list = rig.server.get("/api/sessions/demo/webhooks", oper).await;
        assert_eq!(list.json(), json!({"webhooks": []}), "{deletion}");
    }
    assert_eq!(rig.webhooks.list("other").len(), 1);
    assert!(receiver.is_quiet());
    rig.server.stop().await;
}

/// What happens to a session `demo` the moment a webhook's address is looked
/// up.
#[derive(Default)]
struct Meanwhile(OnceLock<(AppState, Arc<MemoryRegistry>)>, Mutex<Vec<Value>>);

impl Meanwhile {
    async fn happen(&self, steps: &[Value]) {
        let (state, registry) = self.0.get().unwrap();
        for step in steps {
            if step == "create" {
                registry.insert(session("demo", Some("oper1"), "public"));
            } else {
                state.remove_session("demo").await.unwrap();
            }
        }
    }
}

#[async_trait]
impl Resolver for Meanwhile {
    async fn resolve(&self, _: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
        let steps = std::mem::take(&mut *self.1.lock().unwrap());
        self.happen(&steps).await;
        Ok(vec!["127.0.0.1".parse().unwrap()])
    }
}

/// A webhook is its session's, and not the next one's that takes the id.
#[tokio::test]
async fn a_webhook_lives_as_long_as_in_the_reference() {
    let rows = golden("reports")["webhook_lifetime"].clone();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for row in rows {
        let mut receiver = Receiver::start(|_| status(200)).await;
        let names = Arc::new(Meanwhile::default());
        let rig = rig(config(), names.clone()).await;
        let known = (
            rig.server.server.state().clone(),
            rig.server.registry.clone(),
        );
        assert!(names.0.set(known).is_ok());
        let steps = row["meanwhile"].as_array().unwrap();
        if row["when"] == "during" {
            names.1.lock().unwrap().clone_from(steps);
        }
        let url = format!("http://hook.example:{}/", receiver.port);
        let hook = json!({"url": url, "event_types": ["snapshot"]});
        assert_eq!(rig.register(&hook).await.status, row["registered"], "{row}");
        if row["when"] == "after" {
            names.happen(steps).await;
        }
        let listed = rig.webhooks.list("demo").len();
        assert_eq!(json!(listed), row["listed"], "{row}");
        let watched = rig.hub.event_bus().unwrap().subscriber_count("demo");
        assert_eq!(watched, listed, "{row}");
        rig.publish(json!({"type": "snapshot", "data": {"screen": "the next user's"}}));
        for screen in row["delivered"].as_array().unwrap() {
            let event = receiver.next().await.json()["event"].clone();
            assert_eq!(&event["data"]["screen"], screen);
        }
        assert!(receiver.is_quiet(), "{row}");
        rig.server.stop().await;
    }
}

/// Whether a server with this configuration takes a webhook to `url`.
fn guard(host: &str, allow: bool, names: &Arc<Names>) -> WebhookRegistry {
    let mut config = config();
    host.clone_into(&mut config.server.host);
    config.webhooks.allow_loopback_destinations = allow;
    let clock = provide_uterm::hub::new_real_clock();
    let core = ServerCore::new(&config, clock, |_| {}).unwrap();
    let options = WebhookOptions {
        egress: Egress::direct(names.clone()),
        ..WebhookOptions::for_server(&config, &core, Arc::new(MemStore::new()))
    };
    WebhookRegistry::new(core.hub, options)
}

/// Section 6 of the contract, up to its delivery rows.
#[tokio::test]
async fn the_egress_contract() {
    let names = Names::of(&[
        ("private.example", &["10.1.2.3"]),
        ("mixed.example", &["93.184.216.34", "169.254.169.254"]),
        (
            "public.example",
            &["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"],
        ),
        ("empty.example", &[]),
        ("local.example", &["127.0.0.1"]),
        // What the guard must refuse by name alone.
        ("metadata.google.internal", &["93.184.216.34"]),
    ]);
    let refused = Some("webhook url host is not allowed");
    let unresolved = Some("webhook url host could not be resolved");
    // The bind address, the key, and what becomes of loopback.
    for (host, allow, loopback) in [
        ("127.0.0.1", false, None),
        ("localhost", false, None),
        ("0.0.0.0", false, refused),
        ("0.0.0.0", true, None),
        ("127.0.0.1", true, None),
    ] {
        let webhooks = guard(host, allow, &names);
        for (url, expected) in [
            ("http://127.0.0.1:9/", loopback),
            ("http://127.8.8.8/", loopback),
            ("http://[::1]/", loopback),
            ("http://[::ffff:127.0.0.1]/", loopback),
            ("http://localhost/", loopback),
            ("http://LOCALHOST./", loopback),
            ("http://a.localhost/", loopback),
            ("http://local.example/", loopback),
            // The parser reads these as 127.0.0.1, and so does the client.
            ("http://127.1/", loopback),
            ("http://2130706433/", loopback),
            ("http://0x7f.0.0.1/", loopback),
            ("http://169.254.169.254/latest/meta-data/", refused),
            ("http://100.100.100.200/", refused),
            ("http://[fd00:ec2::254]/", refused),
            (
                "http://[fd00:ec2::254%251]/",
                Some("webhook url is invalid"),
            ),
            ("http://[64:ff9b::169.254.169.254]/", refused),
            ("http://[64:ff9b::127.0.0.1]/", refused),
            ("http://[2002:7f00:1::]/", refused),
            ("http://[::ffff:10.0.0.1]/", refused),
            ("http://10.0.0.1/", refused),
            ("http://192.168.1.1/", refused),
            ("http://172.16.0.1/", refused),
            ("http://100.64.0.1/", refused),
            ("http://169.254.1.1/", refused),
            ("http://[fe80::1]/", refused),
            ("http://0.0.0.0/", refused),
            ("http://224.0.0.1/", refused),
            ("http://255.255.255.255/", refused),
            ("http://metadata.google.internal/", refused),
            ("http://Metadata.Google.Internal./", refused),
            ("http://private.example/", refused),
            ("http://mixed.example/", refused),
            ("http://empty.example/", unresolved),
            ("http://unknown.example/", unresolved),
            ("https://public.example/hook", None),
            ("https://93.184.216.34/hook", None),
        ] {
            let verdict = webhooks.validate_url(url).await.err();
            let verdict = verdict.as_ref().map(|error| error.0.as_str());
            assert_eq!(verdict, expected, "{url} on {host}, {allow}");
        }
        // Registering checks again: it is not only the routes that call it.
        let request = WebhookRequest {
            session_id: "demo".to_owned(),
            url: "http://10.0.0.1/".to_owned(),
            secret: Some(Secret::new("s")),
            ..WebhookRequest::default()
        };
        assert!(webhooks.register(request).await.is_err());
    }
}

/// Go `TestEgressIPClassificationParity` over the literals both ports share.
/// Loopback is internal there and has a rule of its own here, which is closed.
#[tokio::test]
async fn literal_addresses_golden() {
    let webhooks = guard("0.0.0.0", false, &Names::of(&[]));
    let go = format!(
        "{}/../provide-uterm-go/server/testdata/egress_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let go: Value = serde_json::from_str(&std::fs::read_to_string(go).unwrap()).unwrap();
    let mut verdicts: Vec<(String, bool)> = Vec::new();
    for case in go["ips"].as_array().unwrap() {
        let ip = case["ip"].as_str().unwrap().to_owned();
        verdicts.push((ip, case["blocked_private"].as_bool().unwrap()));
    }
    for case in golden("egress")["literals"].as_array().unwrap() {
        let ip = case["input"].as_str().unwrap().to_owned();
        verdicts.push((ip, !case["strict"].is_null()));
    }
    let mut checked = 0;
    for (ip, blocked) in &verdicts {
        let Ok(address) = ip.parse::<std::net::IpAddr>() else {
            continue;
        };
        let url = match address {
            std::net::IpAddr::V4(ip) => format!("http://{ip}/"),
            std::net::IpAddr::V6(ip) => format!("http://[{ip}]/"),
        };
        let refused = webhooks.validate_url(&url).await.is_err();
        assert_eq!(refused, *blocked, "{ip}");
        checked += 1;
    }
    assert_eq!((verdicts.len(), checked), (85, 83));
}
