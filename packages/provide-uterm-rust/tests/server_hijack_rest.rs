// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The REST side of a takeover.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use provide_uterm::hub::{PolicyGateError, TelemetryEvent, TelemetrySink};
use serde_json::{json, Value};
use server_support::{golden, token, within, Reply, TestServer};
use server_ws_kit::{
    browser, events, eventually, hub, metric, worker, Censor, Peer, Setup, HIDDEN, SECRET,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const NOBODY: &str = "00000000-0000-0000-0000-000000000000";
const NO_LEASE: &str = "Invalid or expired hijack session.";

/// A worker that answers every request for its screen.
fn answering(mut worker: Peer, screen: &'static str) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Ok(frame) = worker.try_next().await {
            if frame["type"] == "snapshot_req" {
                let prompt = json!({"prompt_id": "shell_prompt"});
                worker
                    .send(json!({"type": "snapshot", "screen": screen, "prompt_detected": prompt}))
                    .await;
            }
        }
    })
}

async fn post(server: &TestServer, path: &str, token: &str, body: Value) -> Reply {
    server.send("POST", path, token, Some(&body)).await
}

/// Takes `s` over as the admin.
async fn acquire(server: &TestServer) -> String {
    let path = "/worker/s/hijack/acquire";
    let reply = post(server, path, &server.tokens.admin, json!({"lease_s": 60})).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.json()["hijack_id"].as_str().unwrap().to_owned()
}

/// Whether `actual` is `expected`, where masked values may be anything.
fn check(case: &str, expected: &Value, actual: &Value, mask: &Value) {
    match (expected, actual) {
        (expected, actual) if expected == mask => assert!(!actual.is_null(), "{case}"),
        (Value::Object(expected), Value::Object(actual)) => {
            let keys = |map: &server_ws_kit::Object| map.keys().cloned().collect::<Vec<_>>();
            assert_eq!(keys(expected), keys(actual), "{case}");
            for (key, value) in expected {
                check(case, value, &actual[key], mask);
            }
        }
        _ => assert_eq!(expected, actual, "{case}"),
    }
}

/// Whoever may set the mode may not take over for that, nor the other way round.
#[tokio::test]
async fn the_mode_and_the_lease_need_a_right_each() {
    let server = Setup::new().start().await;
    let _worker = worker(&server, "s").await;
    for (right, mode, lease) in [("mode", 200, 403), ("hijack", 403, 200)] {
        let scope = format!("session.read session.control.{right}");
        let admin = token("root", "admin", json!({"scope": scope}));
        for (path, body, status) in [
            ("input_mode", json!({"input_mode": "hijack"}), mode),
            ("hijack/acquire", json!({"lease_s": 60}), lease),
        ] {
            let reply = post(&server, &format!("/worker/s/{path}"), &admin, body).await;
            assert_eq!(reply.status, status, "{right} {path} {}", reply.body);
        }
    }
    server.stop().await;
}

/// The reference's answers, one after the other.
#[tokio::test]
async fn recorded_requests() {
    let golden = golden("serverhijack");
    let server = Setup::new().start().await;
    let id = golden["session_id"].as_str().unwrap();
    server.add_session(id, Some("admin1"), "public");
    let mut peer = worker(&server, id).await;
    peer.send(json!({"type": "worker_hello", "input_mode": "open"}))
        .await;
    eventually("open mode", || hub(&server).is_input_open_mode(id)).await;
    let _worker = answering(peer, "$ ");
    let mut answers: HashMap<String, Value> = HashMap::new();
    let mut replayed = 0;
    for probe in golden["probes"].as_array().unwrap() {
        let case = probe["id"].as_str().unwrap();
        let mut path = probe["path"].as_str().unwrap().to_owned();
        if !path.starts_with("/worker/") {
            continue;
        }
        if let Some((head, rest)) = path.split_once("${") {
            let (quoted, tail) = rest.split_once('}').unwrap();
            let mut parts = quoted.split('.');
            let mut value = &answers[parts.next().unwrap()];
            for part in parts.skip(1) {
                value = &value[part];
            }
            path = format!("{head}{}{tail}", value.as_str().unwrap());
        }
        let token = match probe["auth"].as_str().unwrap() {
            "token" => server.tokens.admin.as_str(),
            _ => "",
        };
        let method = probe["method"].as_str().unwrap();
        let reply = server.send(method, &path, token, probe.get("json")).await;
        assert_eq!(reply.status, probe["status"], "{case}: {}", reply.body);
        assert_eq!(
            reply.header("content-type"),
            Some("application/json"),
            "{case}"
        );
        let body = reply.json();
        check(case, &probe["body"], &body, &golden["volatile"]);
        if let Some(keys) = probe["body_keys"].as_array() {
            let mut actual: Vec<_> = body.as_object().unwrap().keys().collect();
            actual.sort();
            assert_eq!(json!(actual), json!(keys), "{case}");
        }
        answers.insert(case.to_owned(), body);
        replayed += 1;
    }
    assert_eq!(replayed, 28);
    server.stop().await;
}

#[tokio::test]
async fn what_the_worker_hears() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    let id = acquire(&server).await;
    let pause = worker.action("pause").await;
    assert_eq!(
        (&pause["owner"], &pause["hijack_id"]),
        (&json!("operator"), &json!(id))
    );
    let state = watcher.until("hijack_state").await;
    assert_eq!(
        (&state["hijacked"], &state["owner"]),
        (&json!(true), &json!("other"))
    );

    let admin = &server.tokens.admin;
    let path = |verb: &str| format!("/worker/s/hijack/{id}/{verb}");
    let long = "é".repeat(200);
    let reply = post(&server, &path("send"), admin, json!({"keys": long})).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.json()["sent"], long.as_str());
    assert_eq!(worker.until("term").await["data"], long.as_str());
    assert_eq!(
        server.send("POST", &path("step"), admin, None).await.status,
        200
    );
    let step = worker.action("step").await;
    assert_eq!(
        (&step["owner"], &step["lease_s"]),
        (&json!("operator"), &json!(0))
    );
    let reply = post(&server, &path("heartbeat"), admin, json!({"lease_s": 90})).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        server
            .send("POST", &path("release"), admin, None)
            .await
            .status,
        200
    );
    assert_eq!(worker.action("resume").await["owner"], "operator");
    while watcher.until("hijack_state").await["hijacked"] != false {}

    let sent = json!({
        "hijack_id": id, "keys": "é".repeat(120), "expect_prompt_id": null, "expect_regex": null,
    });
    let by_id = json!({"hijack_id": id});
    let expected = [
        (
            "hijack_acquired",
            json!({"hijack_id": id, "owner": "operator", "lease_s": 60}),
        ),
        ("hijack_send", sent),
        ("hijack_step", by_id),
        ("hijack_heartbeat", json!({"hijack_id": id, "lease_s": 90})),
        (
            "hijack_released",
            json!({"hijack_id": id, "owner": "operator"}),
        ),
    ];
    let expected = expected.map(|(kind, data)| (kind.to_owned(), data));
    assert_eq!(events(&server, "s"), expected);
    for name in [
        "hijack_acquires_total",
        "hijack_steps_total",
        "hijack_releases_total",
    ] {
        assert_eq!(metric(&server, name), 1, "{name}");
    }
    server.stop().await;
}

/// The reference's corpus: the events of a session are for all who may read it.
#[tokio::test]
async fn what_a_lease_types_is_an_event_without_its_secrets() {
    let golden = golden("security_identity");
    let rows = golden["typed_events"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let server = Setup::new().start().await;
    let _worker = worker(&server, "s").await;
    let id = acquire(&server).await;
    for row in rows {
        let path = format!("/worker/s/hijack/{id}/send");
        let body = json!({"keys": row["keys"]});
        let reply = post(&server, &path, &server.tokens.admin, body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    let mut sent = events(&server, "s");
    sent.retain(|(kind, _)| kind == "hijack_send");
    let sent: Vec<_> = sent.iter().map(|(_, data)| &data["keys"]).collect();
    let want: Vec<_> = rows.iter().map(|row| &row["hijack_send"]).collect();
    assert_eq!(sent, want);
    server.stop().await;
}

#[tokio::test]
async fn without_a_worker() {
    let server = Setup::new().start().await;
    let admin = &server.tokens.admin;
    let no_worker = json!({"error": "No worker connected for this session."});
    let reply = server
        .send("POST", "/worker/s/hijack/acquire", admin, None)
        .await;
    assert_eq!((reply.status, reply.json()), (409, no_worker));
    let reply = server
        .send("POST", "/worker/s/disconnect_worker", admin, None)
        .await;
    assert_eq!(
        (reply.status, reply.json()),
        (404, json!({"error": "No worker connected."}))
    );
    let reply = post(
        &server,
        "/worker/s/input_mode",
        admin,
        json!({"input_mode": "open"}),
    )
    .await;
    assert_eq!(
        (reply.status, reply.json()),
        (404, json!({"error": "No worker registered."}))
    );

    let mut worker = worker(&server, "s").await;
    let reply = server
        .send("POST", "/worker/s/disconnect_worker", admin, None)
        .await;
    assert_eq!(
        (reply.status, reply.json()),
        (200, json!({"ok": true, "worker_id": "s"}))
    );
    assert_eq!(worker.end().await.map(|(code, _)| code), Some(1000));
    server.stop().await;
}

/// A lease that ran out is gone for every request, a heartbeat included.
#[tokio::test]
async fn a_lapsed_lease_is_over() {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup.start().await;
    let _worker = answering(worker(&server, "s").await, "$ ");
    let id = acquire(&server).await;
    let admin = &server.tokens.admin;
    let heartbeat = format!("/worker/s/hijack/{id}/heartbeat");
    clock.set_monotonic(59.0);
    let reply = post(&server, &heartbeat, admin, json!({"lease_s": 10})).await;
    assert_eq!(reply.status, 200);
    clock.set_monotonic(70.0);
    for (method, verb, body) in [
        ("POST", "heartbeat", None),
        ("POST", "send", Some(json!({"keys": "x"}))),
        ("POST", "step", None),
        ("POST", "release", None),
        ("GET", "snapshot", None),
        ("GET", "events", None),
        ("GET", "gui/screenshot", None),
        ("POST", "gui/click", Some(json!({}))),
    ] {
        let path = format!("/worker/s/hijack/{id}/{verb}");
        let reply = server.send(method, &path, admin, body.as_ref()).await;
        assert_eq!(
            (reply.status, reply.json()),
            (404, json!({"error": NO_LEASE})),
            "{verb}"
        );
    }
    // It is free for the next.
    assert_ne!(acquire(&server).await, id);
    server.stop().await;
}

#[tokio::test]
async fn who_may_ask() {
    let server = Setup::new().start().await;
    let _worker = answering(worker(&server, "s").await, "$ ");
    let id = acquire(&server).await;
    let tokens = &server.tokens;
    for (path, body) in [
        ("hijack/acquire".to_owned(), json!({})),
        (format!("hijack/{id}/heartbeat"), json!({})),
        (format!("hijack/{id}/send"), json!({"keys": "x"})),
        (format!("hijack/{id}/step"), json!({})),
        (format!("hijack/{id}/release"), json!({})),
        ("input_mode".to_owned(), json!({"input_mode": "open"})),
        ("disconnect_worker".to_owned(), json!({})),
    ] {
        let path = format!("/worker/s/{path}");
        assert_eq!(
            post(&server, &path, "", body.clone()).await.status,
            401,
            "{path}"
        );
        let reply = post(&server, &path, &tokens.viewer, body).await;
        assert_eq!(reply.status, 403, "{path}");
    }
    // Reading takes the right to the session and the lease's id.
    server.add_session("p", Some("alice"), "private");
    for verb in ["snapshot", "events"] {
        let path = format!("/worker/p/hijack/{NOBODY}/{verb}");
        assert_eq!(
            server.get(&path, &tokens.viewer).await.status,
            403,
            "{verb}"
        );
        let path = format!("/worker/s/hijack/{id}/{verb}");
        assert_eq!(
            server.get(&path, &tokens.viewer).await.status,
            200,
            "{verb}"
        );
    }
    server.stop().await;
}

/// The lease's id does not make its owner.
#[tokio::test]
async fn who_may_release() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let id = acquire(&server).await;
    worker.action("pause").await;
    let release = format!("/worker/s/hijack/{id}/release");
    let scoped = |subject: &str| {
        let claims = json!({"admin_session_scope": "s"});
        token(subject, "admin", claims)
    };
    let reply = server
        .send("POST", &release, &scoped("mallory"), None)
        .await;
    let refusal = (403, json!({"error": "Not the lease owner."}));
    assert_eq!((reply.status, reply.json()), refusal);
    // The session's owner may, though not the one who took it.
    let reply = server.send("POST", &release, &scoped("alice"), None).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    worker.action("resume").await;
    // Another admin of the whole server may.
    let id = acquire(&server).await;
    let root = token("root2", "admin", json!({}));
    let release = format!("/worker/s/hijack/{id}/release");
    assert_eq!(server.send("POST", &release, &root, None).await.status, 200);
    server.stop().await;
}

/// The caller reads what its role may, whatever the lease's holder may.
#[tokio::test]
async fn reads_are_redacted() {
    let server = Setup::new()
        .hub(|hub| hub.output_policy_gate = Some(Arc::new(Censor)))
        .start()
        .await;
    let mut peer = worker(&server, "s").await;
    peer.raw(&format!("password {SECRET}")).await;
    let _worker = answering(peer, "password hunter2-of-the-test");
    let id = acquire(&server).await;
    for (token, hidden) in [(&server.tokens.viewer, true), (&server.tokens.admin, false)] {
        for verb in ["snapshot", "events"] {
            let path = format!("/worker/s/hijack/{id}/{verb}");
            let reply = server.get(&path, token).await;
            assert_eq!(reply.status, 200);
            let shown = (reply.body.contains(HIDDEN), reply.body.contains(SECRET));
            assert_eq!(shown, (hidden, !hidden), "{verb}: {}", reply.body);
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn events_by_page() {
    let server = Setup::new().start().await;
    let mut peer = worker(&server, "s").await;
    let id = acquire(&server).await;
    for n in 0..5 {
        peer.raw(&format!("line {n}")).await;
    }
    eventually("the lines", || events(&server, "s").len() == 6).await;
    let admin = &server.tokens.admin;
    let path = |query: &str| format!("/worker/s/hijack/{id}/events{query}");
    let page = server.get(&path("?limit=2"), admin).await.json();
    let keys: Vec<_> = page
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let expected = [
        "ok",
        "worker_id",
        "hijack_id",
        "after_seq",
        "latest_seq",
        "min_event_seq",
        "has_more",
        "events",
        "lease_expires_at",
    ];
    assert_eq!(keys, expected);
    assert_eq!(
        (&page["has_more"], &page["after_seq"]),
        (&json!(true), &json!(0))
    );
    assert_eq!(page["events"].as_array().unwrap().len(), 2);
    let last = page["events"][1]["seq"].as_u64().unwrap();
    let rest = server
        .get(&path(&format!("?after_seq={last}")), admin)
        .await
        .json();
    assert_eq!(rest["has_more"], false);
    assert_eq!(rest["events"].as_array().unwrap().len(), 4);
    assert_eq!(rest["events"][3]["data"], json!({"data": "line 4"}));
    for query in ["?limit=0", "?limit=2001", "?after_seq=-1", "?limit=x"] {
        assert_eq!(server.get(&path(query), admin).await.status, 422, "{query}");
    }
    server.stop().await;
}

/// A second look waits for a newer screen, and gives up after the wait.
#[tokio::test]
async fn snapshots_are_waited_for() {
    let server = Setup::new().start().await;
    let mut peer = worker(&server, "s").await;
    let id = acquire(&server).await;
    let admin = &server.tokens.admin;
    let path = format!("/worker/s/hijack/{id}/snapshot?wait_ms=50");
    let reply = server.get(&path, admin).await.json();
    assert_eq!(
        (&reply["snapshot"], &reply["prompt_id"]),
        (&Value::Null, &Value::Null)
    );
    peer.until("snapshot_req").await;
    peer.send(json!({"type": "snapshot", "screen": "one", "prompt_detected": {"prompt_id": "p"}}))
        .await;
    let first = server.get(&path, admin).await.json();
    assert_eq!(
        (&first["snapshot"]["screen"], &first["prompt_id"]),
        (&json!("one"), &json!("p"))
    );
    let again = server.get(&path, admin).await.json();
    assert_eq!(again["snapshot"], Value::Null);
    for wait in ["49", "10001"] {
        let path = format!("/worker/s/hijack/{id}/snapshot?wait_ms={wait}");
        assert_eq!(server.get(&path, admin).await.status, 422, "{wait}");
    }
    server.stop().await;
}

#[tokio::test]
async fn keys_that_are_not_sent() {
    let server = Setup::new()
        .hub(|hub| hub.max_input_chars = 200)
        .start()
        .await;
    let _worker = answering(worker(&server, "s").await, "login: ");
    let id = acquire(&server).await;
    let admin = &server.tokens.admin;
    let path = format!("/worker/s/hijack/{id}/send");
    let quick = |mut body: Value| {
        body["timeout_ms"] = 100.into();
        body["poll_interval_ms"] = 50.into();
        body
    };
    let guard = "prompt_guard_not_satisfied";
    for (body, status, error) in [
        (json!({"keys": ""}), 400, "keys must not be empty."),
        (
            json!({"keys": "x".repeat(201)}),
            400,
            "keys too long: 201 > 200",
        ),
        (
            quick(json!({"keys": "x", "expect_prompt_id": "root"})),
            409,
            guard,
        ),
        (
            quick(json!({"keys": "x", "expect_regex": "no such text"})),
            409,
            guard,
        ),
    ] {
        let reply = post(&server, &path, admin, body).await;
        assert_eq!(
            (reply.status, &reply.json()["error"]),
            (status, &json!(error))
        );
    }
    // A pattern that is none is the caller's mistake, not the server's.
    let reply = post(
        &server,
        &path,
        admin,
        quick(json!({"keys": "x", "expect_regex": "("})),
    )
    .await;
    assert_eq!(reply.status, 409);
    assert_ne!(reply.json()["error"], guard);

    let matching =
        json!({"keys": "bob", "expect_regex": "login", "expect_prompt_id": "shell_prompt"});
    assert_eq!(post(&server, &path, admin, matching).await.status, 200);

    for body in [
        json!({}),
        json!([]),
        json!({"keys": 5}),
        json!({"keys": "x".repeat(10_001)}),
        json!({"keys": "x", "timeout_ms": 99}),
        json!({"keys": "x", "timeout_ms": 30_001}),
        json!({"keys": "x", "poll_interval_ms": "soon"}),
        json!({"keys": "x", "expect_regex": 7}),
    ] {
        assert_eq!(
            post(&server, &path, admin, body.clone()).await.status,
            422,
            "{body}"
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn bodies_are_checked() {
    let server = Setup::new().start().await;
    let _worker = answering(worker(&server, "s").await, "$ ");
    let admin = &server.tokens.admin;
    let path = "/worker/s/hijack/acquire";
    for body in [
        json!({"lease_s": 0}),
        json!({"lease_s": 14_401}),
        json!({"lease_s": "long"}),
        json!({"lease_s": 1.5}),
        json!({"owner": null}),
        json!({"owner": 5}),
        json!({"owner": "x".repeat(5000)}),
    ] {
        let reply = post(&server, path, admin, body.clone()).await;
        assert_eq!(reply.status, 422, "{body}");
        assert_eq!(reply.json()["detail"][0]["loc"][0], "body", "{body}");
    }
    assert!(!hub(&server).check_still_hijacked("s"));
    // No body at all means the defaults.
    let reply = server.send("POST", path, admin, None).await;
    assert_eq!(
        (reply.status, &reply.json()["owner"]),
        (200, &json!("operator"))
    );
    server.stop().await;
}

#[tokio::test]
async fn callers_are_limited() {
    let (setup, _clock) = Setup::new().manual_clock();
    let server = setup
        .hub(|hub| {
            hub.rest_acquire_rate_limit_per_sec = 1.0;
            hub.rest_send_rate_limit_per_sec = 1.0;
        })
        .start()
        .await;
    let _worker = answering(worker(&server, "s").await, "$ ");
    let id = acquire(&server).await;
    let admin = &server.tokens.admin;
    let limited = json!({"error": "rate_limited"});
    let reply = post(&server, "/worker/s/hijack/acquire", admin, json!({})).await;
    assert_eq!((reply.status, reply.json()), (429, limited.clone()));
    let mut statuses = Vec::new();
    for _ in 0..4 {
        let step = format!("/worker/s/hijack/{id}/step");
        statuses.push(server.send("POST", &step, admin, None).await.status);
    }
    assert_eq!(statuses.last(), Some(&429), "{statuses:?}");
    assert_eq!(statuses[0], 200);
    assert_eq!(metric(&server, "rest_acquire_rate_limited_total"), 1);
    assert!(metric(&server, "rest_step_rate_limited_total") > 0);
    server.stop().await;
}

/// Holds a takeover up just before it is answered.
#[derive(Default)]
struct Slow {
    entered: Notify,
    go_on: Notify,
}

#[async_trait]
impl TelemetrySink for Slow {
    async fn emit(&self, event: TelemetryEvent) -> Result<(), PolicyGateError> {
        if event.event_type == "hijack.acquired" {
            self.entered.notify_one();
            self.go_on.notified().await;
        }
        Ok(())
    }
}

/// Nobody could use or end a lease whose id got lost with its connection.
#[tokio::test]
async fn a_client_that_hangs_up_leaves_no_lease() {
    let sink = Arc::new(Slow::default());
    let shared = Arc::clone(&sink);
    let server = Setup::new()
        .hub(|hub| hub.telemetry_sink = Some(shared))
        .start()
        .await;
    let mut worker = worker(&server, "s").await;
    let mut client = TcpStream::connect(server.address).await.unwrap();
    let request = format!(
        "POST /worker/s/hijack/acquire HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\r\n",
        server.address, server.tokens.admin
    );
    client.write_all(request.as_bytes()).await.unwrap();
    within(sink.entered.notified()).await;
    assert!(hub(&server).check_still_hijacked("s"));
    client.shutdown().await.unwrap();
    // Long enough for the server to be told.
    tokio::time::sleep(Duration::from_millis(50)).await;
    sink.go_on.notify_one();
    worker.action("resume").await;
    let hub = hub(&server);
    eventually("the release", || !hub.check_still_hijacked("s")).await;
    // It may only be done sending, and is told.
    let mut answer = String::new();
    within(client.read_to_string(&mut answer)).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    assert!(answer.contains("closed before the hijack"), "{answer}");
    server.stop().await;
}

/// Every route holds its ids to the reference's patterns.
#[tokio::test]
async fn malformed_ids() {
    const LEASED: [(&str, &str); 11] = [
        ("POST", "heartbeat"),
        ("GET", "snapshot"),
        ("GET", "events"),
        ("POST", "send"),
        ("POST", "step"),
        ("POST", "release"),
        ("GET", "gui/screenshot"),
        ("POST", "gui/click"),
        ("POST", "gui/type"),
        ("POST", "gui/key"),
        ("POST", "gui/drag"),
    ];
    let server = Setup::new().start().await;
    let refused = async |method: &str, path: &str, name: &str| {
        let body = json!({});
        let admin = &server.tokens.admin;
        let reply = server.send(method, path, admin, Some(&body)).await;
        assert_eq!(reply.status, 422, "{method} {path}: {}", reply.body);
        let detail = &reply.json()["detail"][0];
        assert_eq!(detail["type"], "string_pattern_mismatch", "{path}");
        assert_eq!(detail["loc"], json!(["path", name]), "{path}");
    };
    for bad in ["a%20b", "a.b", "a%0a", "a%2Fb"] {
        for route in [
            "hijack/acquire",
            "gui/attach",
            "input_mode",
            "disconnect_worker",
        ] {
            refused("POST", &format!("/worker/{bad}/{route}"), "worker_id").await;
        }
        for (method, route) in LEASED {
            let path = format!("/worker/{bad}/hijack/{NOBODY}/{route}");
            refused(method, &path, "worker_id").await;
        }
    }
    for bad in ["ABC", "g", "a_b", &"a".repeat(65)] {
        for (method, route) in LEASED {
            let path = format!("/worker/s/hijack/{bad}/{route}");
            refused(method, &path, "hijack_id").await;
        }
    }
}
