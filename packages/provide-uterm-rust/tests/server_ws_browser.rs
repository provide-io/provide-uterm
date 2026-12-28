// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The browser WebSocket: the greeting, who may do what, and its limits.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use async_trait::async_trait;
use proptest::prelude::*;
use provide_uterm::fanout::FanOutGroup;
use provide_uterm::frames::make_hello_frame_with_defaults;
use provide_uterm::hub::{
    BrowserConn, ManualClock, RoleResolveError, RoleResolver, TermHubConfig, WebSocketRejection,
};
use provide_uterm::server::encode_message;
use serde_json::{json, Value};
use server_support::{object, token, TestServer};
use server_ws_kit::{browser, events, eventually, hub, metric, worker, Guard, Peer, Setup};

fn has(heard: &[server_ws_kit::Object], kind: &str) -> bool {
    heard.iter().any(|frame| frame["type"] == kind)
}

/// `hello` field by field, in the reference's order.
#[tokio::test]
async fn the_greeting() {
    let server = Setup::new().start().await;
    let (_, hello) = browser(&server, "s", &server.tokens.admin).await;
    let resume_token = hello["resume_token"].clone();
    assert!(resume_token.as_str().is_some_and(|token| token.len() >= 32));
    let expected = json!({
        "type": "hello",
        "worker_id": "s",
        "can_hijack": true,
        "hijacked": false,
        "hijacked_by_me": false,
        "worker_online": false,
        "input_mode": "hijack",
        "role": "admin",
        "hijack_control": "ws",
        "hijack_step_supported": true,
        "capabilities": {"hijack_control": "ws", "hijack_step_supported": true},
        "resume_supported": true,
        "resume_token": resume_token,
        "protocol_version": 1,
        "protocol": {"selected": 1, "server_min": 1, "server_max": 1},
        "presence_enabled": true,
        "mcp_supported": true,
        "vnc_supported": true,
    });
    assert_eq!(Value::Object(hello).to_string(), expected.to_string());
    server.stop().await;

    // Without a store there is nothing to resume with, and trying is no error.
    let server = Setup::new()
        .hub(|hub| hub.resume_store = None)
        .start()
        .await;
    let (mut viewer, hello) = browser(&server, "s", &server.tokens.viewer).await;
    assert_eq!(hello["resume_supported"], false);
    assert_eq!(hello["resume_token"], Value::Null);
    assert_eq!(
        (&hello["can_hijack"], &hello["role"]),
        (&json!(false), &json!("viewer"))
    );
    viewer.send(json!({"type": "resume", "token": "x"})).await;
    assert_eq!(viewer.heard().await.len(), 0);
    server.stop().await;
}

/// The server and the frame builder both promise what the cross-port contract
/// says this port does.
#[tokio::test]
async fn the_greeting_keeps_the_contract() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/behavior.json");
    let contract: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let promised = contract["hello_defaults"]["rust"].as_object().unwrap();
    assert!(!promised.is_empty());
    let server = Setup::new().start().await;
    let (_, hello) = browser(&server, "s", &server.tokens.admin).await;
    let built = serde_json::to_value(make_hello_frame_with_defaults()).unwrap();
    for (flag, value) in promised {
        assert_eq!((&hello[flag], &built[flag]), (value, value), "{flag}");
    }
    server.stop().await;
}

/// A browser gets the stored screen, or has the worker asked for one.
#[tokio::test]
async fn the_first_screen() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let _early = browser(&server, "s", &server.tokens.viewer).await;
    worker.until("snapshot_req").await;
    worker
        .send(json!({"type": "snapshot", "screen": "$ "}))
        .await;
    eventually("the snapshot", || !events(&server, "s").is_empty()).await;
    let (mut late, hello) = browser(&server, "s", &server.tokens.viewer).await;
    assert_eq!(hello["worker_online"], true);
    assert_eq!(late.next().await["screen"], "$ ");
    server.stop().await;
}

#[tokio::test]
async fn refused_browsers_leave_no_trace() {
    let server = Setup::new()
        .hub(|hub| {
            hub.max_connections_per_principal = 1;
            hub.max_workers = 2;
        })
        .start()
        .await;
    server.add_session("p", Some("alice"), "private");
    let open = async |id: &str, token: &str| {
        let path = format!("/ws/browser/{id}/term");
        Peer::new(server.websocket(&path, token).await.unwrap())
    };
    for id in ["p", "unknown"] {
        let path = format!("/ws/browser/{id}/term");
        let refused = server.websocket(&path, &server.tokens.viewer).await;
        let (status, body) = refused.unwrap_err();
        assert_eq!(
            (status, body.as_str()),
            (403, r#"{"detail":"insufficient privileges"}"#)
        );
        assert!(!hub(&server).registry().contains(id), "{id}");
    }
    let (first, _) = browser(&server, "s", &server.tokens.viewer).await;
    let mut second = open("s", &server.tokens.viewer).await;
    let (code, reason) = second.end().await.unwrap();
    assert_eq!(code, 1008);
    assert!(reason.contains("too many"), "{reason}");
    first.close().await;
    eventually("the browser to go", || {
        !hub(&server).registry().contains("s")
    })
    .await;
    assert_eq!(metric(&server, "ws_disconnect_browser_total"), 1);
    server.stop().await;
}

/// Whoever knows the roles.
struct Oracle(Result<Option<String>, RoleResolveError>);

#[async_trait]
impl RoleResolver for Oracle {
    async fn resolve_role(
        &self,
        browser: &BrowserConn,
        _worker_id: &str,
    ) -> Result<Option<String>, RoleResolveError> {
        // Whom it is about is known, and nothing can be said to them yet.
        let browser = browser.socket();
        assert!(browser.principal().is_some());
        assert!(browser.holder().is_some());
        assert!(browser.send_text("x").await.is_err());
        assert!(browser.close(1000, "").await.is_err());
        self.0.clone()
    }
}

/// It may be another time, so it is no 403.
#[tokio::test]
async fn a_role_that_cannot_be_decided_is_no_refusal() {
    let failed = RoleResolveError::Failed("down".to_owned());
    let not_you = RoleResolveError::Rejected(WebSocketRejection::policy("not you"));
    for (says, status, detail) in [
        (failed, 503, "browser role resolution failed"),
        (not_you, 403, "not you"),
    ] {
        let setup = Setup::new().hub(move |hub| {
            hub.resolve_browser_role = Some(Arc::new(Oracle(Err(says))));
        });
        let server = setup.start().await;
        let path = "/ws/browser/s/term";
        let refused = server.websocket(path, &server.tokens.admin).await;
        let body = json!({"detail": detail}).to_string();
        assert_eq!(refused.unwrap_err(), (status, body));
        assert!(!hub(&server).registry().contains("s"));
        server.stop().await;
    }
}

/// The whole life of a takeover from the dashboard.
#[tokio::test]
async fn taking_over() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    let (mut other, _) = browser(&server, "s", &server.tokens.admin).await;
    admin.heard().await;
    other.heard().await;

    admin.send(json!({"type": "hijack_request"})).await;
    let pause = worker.action("pause").await;
    assert_eq!(pause["owner"], "dashboard");
    let state = admin.until("hijack_state").await;
    assert_eq!(
        (&state["hijacked"], &state["owner"]),
        (&json!(true), &json!("me"))
    );
    assert_eq!(other.until("hijack_state").await["owner"], "other");

    // The other cannot take, step, release, extend or type.
    other.send(json!({"type": "hijack_request"})).await;
    assert_eq!(other.error().await, "Already hijacked by another client.");
    assert_eq!(other.until("hijack_state").await["owner"], "other");
    for frame in [
        "hijack_step",
        "hijack_release",
        "heartbeat",
        "snapshot_req",
        "analyze_req",
    ] {
        other.send(json!({"type": frame})).await;
    }
    other.raw("not mine").await;
    let heard = other.heard().await;
    assert!(!has(&heard, "heartbeat_ack"), "{heard:?}");

    admin.send(json!({"type": "heartbeat"})).await;
    let ack = admin.until("heartbeat_ack").await;
    assert!(ack["lease_expires_at"].as_f64() > ack["ts"].as_f64());
    admin.send(json!({"type": "hijack_step"})).await;
    admin.raw("ls\r").await;
    admin.send(json!({"type": "input", "data": "pwd\r"})).await;
    admin.send(json!({"type": "snapshot_req"})).await;
    admin.send(json!({"type": "analyze_req"})).await;
    let forwarded = json!({"type": "http_action", "id": "r1", "action": "forward"});
    admin.send(forwarded.clone()).await;
    // Nothing of the other's came between.
    let step = worker.next().await;
    assert_eq!(
        (&step["action"], &step["owner"]),
        (&json!("step"), &json!("dashboard"))
    );
    assert_eq!(worker.next().await["data"], "ls\r");
    assert_eq!(worker.next().await["data"], "pwd\r");
    assert_eq!(worker.next().await["type"], "snapshot_req");
    assert_eq!(worker.next().await["type"], "analyze_req");
    assert_eq!(Value::Object(worker.next().await), forwarded);

    admin.send(json!({"type": "hijack_release"})).await;
    assert_eq!(worker.action("resume").await["owner"], "dashboard");
    while other.until("hijack_state").await["hijacked"] != false {}
    // Again it does nothing.
    admin.send(json!({"type": "hijack_release"})).await;
    admin.heard().await;

    let told: Vec<_> = events(&server, "s")
        .into_iter()
        .filter(|(kind, _)| kind.starts_with("hijack_"))
        .collect();
    let by = |kind: &str| (kind.to_owned(), json!({"owner": "dashboard_ws"}));
    let expected = ["hijack_acquired", "hijack_step", "hijack_released"].map(by);
    assert_eq!(told, expected);
    for (name, times) in [
        ("hijack_acquires_total", 1),
        ("hijack_conflicts_total", 1),
        ("hijack_steps_total", 1),
        ("hijack_releases_total", 1),
    ] {
        assert_eq!(metric(&server, name), times, "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn takeovers_that_cannot_be() {
    let server = Setup::new().start().await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    admin.send(json!({"type": "hijack_request"})).await;
    assert_eq!(admin.error().await, "No worker connected for this session.");
    assert_eq!(admin.next().await["type"], "hijack_state");

    let mut worker = worker(&server, "s").await;
    for token in [&server.tokens.viewer, &server.tokens.operator] {
        let (mut other, _) = browser(&server, "s", token).await;
        other.send(json!({"type": "hijack_request"})).await;
        assert_eq!(other.error().await, "Hijack requires admin role.");
    }
    worker
        .send(json!({"type": "worker_hello", "input_mode": "open"}))
        .await;
    while admin.until("hijack_state").await["input_mode"] != "open" {}
    admin.send(json!({"type": "hijack_request"})).await;
    let refusal = "Hijack not available in open input mode.";
    assert_eq!(admin.error().await, refusal);
    server.stop().await;
}

/// Leaving gives the session back.
#[tokio::test]
async fn an_owner_that_leaves_releases() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    admin.send(json!({"type": "hijack_request"})).await;
    worker.action("pause").await;
    assert_eq!(watcher.until("hijack_state").await["hijacked"], true);
    // Without a closing handshake.
    drop(admin);
    worker.action("resume").await;
    let told = [watcher.next().await, watcher.next().await];
    let of = |kind: &str| told.iter().find(|frame| frame["type"] == kind);
    assert_eq!(of("hijack_state").unwrap()["hijacked"], false);
    assert!(of("presence_leave").is_some(), "{told:?}");
    let released = json!({"owner": "dashboard_ws_disconnect"});
    let released = ("hijack_released".to_owned(), released);
    eventually("the event", || events(&server, "s").contains(&released)).await;
    server.stop().await;
}

/// In open mode operators and admins type, viewers never do.
#[tokio::test]
async fn who_may_type() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    worker
        .send(json!({"type": "worker_hello", "input_mode": "open"}))
        .await;
    let is_open = || hub(&server).is_input_open_mode("s");
    eventually("open mode", is_open).await;
    let (mut viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
    viewer.raw("viewer").await;
    viewer
        .send(json!({"type": "input", "data": "viewer"}))
        .await;
    let http = json!({"type": "http_inspect_toggle", "enabled": true});
    viewer.send(http.clone()).await;
    viewer.heard().await;
    // An operator of the session, not of the server.
    let alice = token("alice", "operator", json!({}));
    let (mut operator, hello) = browser(&server, "s", &alice).await;
    let may = hello["role"] != "viewer";
    assert!(may, "{hello:?}");
    operator.send(json!({"type": "input"})).await;
    operator.send(json!({"type": "input", "data": 5})).await;
    operator.send(http.clone()).await;
    operator.heard().await;
    let mut got = Vec::new();
    while got.len() < 2 {
        let frame = worker.next().await;
        if frame["type"] != "snapshot_req" {
            got.push(Value::Object(frame));
        }
    }
    assert_eq!(got, [json!({"type": "term", "data": "5"}), http]);
    server.stop().await;
}

async fn limited(change: fn(&mut TermHubConfig)) -> (TestServer, Arc<ManualClock>) {
    let (setup, clock) = Setup::new().manual_clock();
    (setup.hub(change).start().await, clock)
}

/// Typing and everything else have limits of their own.
#[tokio::test]
async fn input_is_limited() {
    let (server, clock) = limited(|hub| hub.browser_rate_limit_per_sec = 2.0).await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    for _ in 0..5 {
        admin.raw("x").await;
    }
    let limited = |heard: &[server_ws_kit::Object]| {
        heard
            .iter()
            .filter(|f| f.get("message") == Some(&json!("rate_limited")))
            .count()
    };
    assert_eq!(limited(&admin.heard().await), 3);
    assert_eq!(metric(&server, "ws_browser_rate_limited_total"), 3);
    clock.set_monotonic(0.5);
    admin.send(json!({"type": "input", "data": "y"})).await;
    admin.send(json!({"type": "input", "data": "y"})).await;
    assert_eq!(limited(&admin.heard().await), 1);
    server.stop().await;
}

#[tokio::test]
async fn control_frames_are_limited() {
    let (server, clock) = limited(|hub| hub.browser_control_rate_limit_per_sec = 2.0).await;
    let (mut viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
    viewer.send(json!({"type": "ping"})).await;
    // One without a type is no way around it.
    viewer.send(json!({"no": "type"})).await;
    viewer.send(json!({"type": "ping"})).await;
    viewer.raw("x").await;
    assert_eq!(viewer.next().await["type"], "pong");
    assert_eq!(viewer.error().await, "rate_limited");
    clock.set_monotonic(1.0);
    viewer.heard().await;
    assert_eq!(metric(&server, "ws_browser_control_rate_limited_total"), 1);
    assert_eq!(metric(&server, "ws_browser_rate_limited_total"), 0);
    server.stop().await;
}

#[tokio::test]
async fn broken_framing_and_size() {
    let server = Setup::new()
        .hub(|hub| hub.max_ws_message_bytes = 2048)
        .start()
        .await;
    let (mut peer, _) = browser(&server, "s", &server.tokens.admin).await;
    peer.raw("\u{10}\u{2}zzzzzzzz:{}").await;
    assert_eq!(peer.end().await.map(|(code, _)| code), Some(1003));
    let (mut peer, _) = browser(&server, "s", &server.tokens.admin).await;
    peer.raw(&"x".repeat(2049)).await;
    if let Some((code, _)) = peer.end().await {
        assert_eq!(code, 1009);
    }
    eventually("both to go", || !hub(&server).registry().contains("s")).await;
    server.stop().await;
}

#[tokio::test]
async fn presence() {
    let server = Setup::new().start().await;
    let (mut first, _) = browser(&server, "s", &server.tokens.admin).await;
    let path = "/ws/browser/s/term";
    let second = server.websocket(path, &server.tokens.viewer).await;
    let mut second = Peer::new(second.unwrap());
    let roster = second.until("presence_sync").await;
    assert_eq!(roster["users"].as_array().unwrap().len(), 2, "{roster:?}");
    second.heard().await;
    second
        .send(json!({"type": "presence_update", "scroll_line": 3, "typing": true}))
        .await;
    let update = loop {
        let update = first.until("presence_update").await;
        if update["scroll_line"] == 3 {
            break update;
        }
    };
    assert_eq!(update["typing"], true);
    // What JSON cannot say no browser may be sent.
    for number in ["1e999", "-1e999", "NaN"] {
        let frame = format!(r#"{{"type":"presence_update","scroll_line":{number}}}"#);
        let frame = format!("\u{10}\u{2}{:08x}:{frame}", frame.len());
        let mut hostile = browser(&server, "s", &server.tokens.operator).await.0;
        hostile.raw(&frame).await;
        let ended = hostile.end().await;
        assert_eq!(ended, Some((1003, "invalid control json".to_owned())));
    }
    let gone = second.socket.close(None).await;
    assert!(gone.is_ok());
    first.until("presence_leave").await;
    for frame in first.heard().await {
        let line = &frame.get("scroll_line").cloned().unwrap_or_default();
        assert!(
            line.is_null() || line.as_f64().is_some_and(f64::is_finite),
            "{frame:?}"
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn commands_to_a_group() {
    let server = Setup::new().start().await;
    server.add_session("t", Some("alice"), "public");
    let mut workers = [worker(&server, "s").await, worker(&server, "t").await];
    for worker in &mut workers {
        worker
            .send(json!({"type": "worker_hello", "input_mode": "open"}))
            .await;
    }
    let is_open = || {
        ["s", "t"]
            .iter()
            .all(|id| hub(&server).is_input_open_mode(id))
    };
    eventually("open mode", is_open).await;
    let mut group = FanOutGroup::new("g", "both", vec!["s".to_owned(), "t".to_owned()], 0.0);
    group.quiesce_ms = 50;
    group.max_response_ms = 2000;
    let id = server
        .server
        .state()
        .fanout
        .create_group(group, "/admin1")
        .unwrap();

    let (mut viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
    let send = json!({"type": "fanout_send", "group_id": id, "data": "uptime\r"});
    viewer.send(send.clone()).await;
    assert_eq!(viewer.error().await, "global admin role required");

    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    // An unknown group is not talked about; nonsense is no command.
    admin
        .send(json!({"type": "fanout_send", "group_id": "nope", "data": "x"}))
        .await;
    let heard = admin.heard().await;
    assert!(!has(&heard, "fanout_result") && !has(&heard, "error"));
    for (group, data, wrong) in [
        (json!(id), json!(7), "data"),
        (json!(id), json!(null), "data"),
        (json!([id]), json!("x"), "group_id"),
        (json!({}), json!([]), "group_id"),
    ] {
        admin
            .send(json!({"type": "fanout_send", "group_id": group, "data": data}))
            .await;
        assert_eq!(admin.error().await, format!("{wrong} must be a string"));
    }
    admin.send(send).await;
    for worker in &mut workers {
        assert_eq!(worker.until("term").await["data"], "uptime\r");
        worker.raw("up 3 days").await;
    }
    let result = admin.until("fanout_result").await;
    assert_eq!(result.keys().next().unwrap(), "type");
    assert_eq!(
        (&result["group_id"], &result["command"]),
        (&json!(id), &json!("uptime\r"))
    );
    assert_eq!(result["results"].as_array().unwrap().len(), 2);
    assert_eq!(result["error"], Value::Null);
    assert_eq!(result["failed_sessions"], json!([]));
    server.stop().await;
}

async fn guarded() -> (TestServer, Peer, Peer, Peer, Arc<ManualClock>) {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup
        .hub(|hub| hub.policy_gate = Some(Arc::new(Guard)))
        .start()
        .await;
    let mut worker = worker(&server, "s").await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    let (viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
    admin.send(json!({"type": "hijack_request"})).await;
    worker.action("pause").await;
    admin.until("hijack_state").await;
    (server, worker, admin, viewer, clock)
}

/// A command that needs approval waits, with whatever is typed after it.
#[tokio::test]
async fn an_approved_command_goes_on() {
    let (server, mut worker, mut admin, _viewer, _) = guarded().await;
    admin.raw("halt").await;
    admin.error().await;
    admin.raw("rm x\r").await;
    let pending = admin.until("approval_pending").await;
    assert_eq!(pending["request_id"], "req-1");
    admin.raw("ls\r").await;
    admin.heard().await;
    let approved = hub(&server)
        .resolve_approval("req-1", true, None, Some("boss"))
        .await;
    assert!(approved.is_some());
    assert_eq!(worker.until("term").await["data"], "rm x\r");
    assert_eq!(worker.until("term").await["data"], "ls\r");
    assert_eq!(
        admin.until("approval_resolved").await["outcome"],
        "approved"
    );
    server.stop().await;
}

/// Who may decide reads the command as it was typed, also who connects later.
#[tokio::test]
async fn a_waiting_command_is_shown_to_who_may_decide() {
    let (server, _worker, mut admin, mut viewer, _) = guarded().await;
    admin.raw("rm --password=hunter2 x\r").await;
    let shown = |frame: &server_ws_kit::Object| frame["command"].clone();
    let whole = "rm --password=hunter2 x\r";
    assert_eq!(shown(&admin.until("approval_pending").await), whole);
    let without = "rm --[PASSWORD_REDACTED] x\r";
    assert_eq!(shown(&viewer.until("approval_pending").await), without);
    let (mut late, _) = browser(&server, "s", &server.tokens.admin).await;
    assert_eq!(shown(&late.until("approval_pending").await), whole);
    let (mut late, _) = browser(&server, "s", &server.tokens.viewer).await;
    assert!(!has(&late.heard().await, "approval_pending"));
    server.stop().await;
}

/// The banner holds real escapes: a terminal would show others as text.
#[tokio::test]
async fn a_rejected_command_is_announced() {
    let (server, _worker, mut admin, mut viewer, _) = guarded().await;
    admin.raw("rm x\r").await;
    admin.until("approval_pending").await;
    let rejected = hub(&server)
        .resolve_approval("req-1", false, Some("no"), Some("boss"))
        .await;
    assert!(rejected.is_some());
    for reader in [&mut admin, &mut viewer] {
        let banner = reader.until("term").await["data"].clone();
        let banner = banner.as_str().unwrap();
        assert!(banner.starts_with("\r\u{1b}[31m[REJECTED]"), "{banner:?}");
        assert!(
            !banner.contains("\\x1b") && !banner.contains("\\r"),
            "{banner:?}"
        );
    }
    server.stop().await;
}

fn frame() -> impl Strategy<Value = Value> {
    let kinds = [
        "input",
        "resume",
        "presence_update",
        "queued_input",
        "control_request",
        "fanout_send",
        "snapshot_req",
        "analyze_req",
        "heartbeat",
        "hijack_request",
        "hijack_step",
        "hijack_release",
        "ping",
        "http_action",
        "http_intercept_toggle",
        "hello",
        "",
    ];
    let keys = [
        "data",
        "token",
        "group_id",
        "scroll_line",
        "typing",
        "keys",
        "queue_mode",
    ];
    let value = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "[a-z\u{1b}é\r]{0,8}".prop_map(Value::from),
        Just(json!([1, "a"])),
        Just(json!({"a": {"b": null}})),
    ];
    let fields = prop::collection::vec((prop::sample::select(keys.to_vec()), value), 0..4);
    (prop::sample::select(kinds.to_vec()), fields).prop_map(|(kind, fields)| {
        let mut frame = json!({"type": kind});
        for (key, value) in fields {
            frame[key] = value;
        }
        frame
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Any frames in any order leave the connection answering, and nothing of
    /// a viewer's reaches the worker's terminal.
    #[test]
    fn no_frame_breaks_the_connection(frames in prop::collection::vec(frame(), 1..12)) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let server = Setup::new().start().await;
            let mut worker = worker(&server, "s").await;
            let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
            let (mut viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
            for frame in &frames {
                viewer.raw(&encode_message(&object(frame.clone()))).await;
            }
            viewer.raw("viewer").await;
            viewer.heard().await;
            for frame in frames {
                admin.send(frame).await;
            }
            admin.heard().await;
            admin.send(json!({"type": "hijack_request"})).await;
            admin.raw("last").await;
            admin.heard().await;
            loop {
                let frame = worker.next().await;
                assert_ne!(frame.get("data"), Some(&json!("viewer")));
                if frame.get("data") == Some(&json!("last")) {
                    break;
                }
            }
            tokio::join!(worker.end(), admin.end(), viewer.end(), server.stop());
        });
    }
}
