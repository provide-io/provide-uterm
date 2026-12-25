// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `spec/session_lifecycle_security_scenarios.json` over the public routes of
//! a running server.

#![cfg(test)]

mod scenario_support;
mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use futures_util::future::join_all;
use futures_util::SinkExt as _;
use provide_uterm::hub::{OutputPolicyGate, PolicyContext, PolicyGateError, TermHub};
use provide_uterm::redaction::RedactionRule;
use provide_uterm::server::encode_message;
use provide_uterm::serverauth::verify_webhook_signature;
use provide_uterm::serverconfig::Secret;
use provide_uterm::tunnelclient::{encode_frame, CHANNEL_DATA, FLAG_DATA};
use scenario_support::{string, Contract};
use serde_json::{json, Value};
use server_admin_kit::Receiver;
use server_support::{object, token, TestServer, WORKER_TOKEN};
use server_ws_kit::{browser, events, eventually, hub, worker, Object, Peer, Setup};
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::Message;

const POLICY_SECRET: &str = "lifecycle-policy-secret"; // pragma: allowlist secret
/// How long to listen for what must not come.
const QUIET: Duration = Duration::from_millis(150);

async fn serve(setup: Setup, input: &Value) -> TestServer {
    let server = setup.start().await;
    server.add_session(string(&input["worker_id"]), None, "public");
    server
}

fn admin(subject: &Value) -> String {
    token(string(subject), "admin", json!({}))
}

/// Whether the session is `whose`, as a `hijack_state` tells it.
fn is_held_by(frame: &Object, whose: &str) -> bool {
    frame["type"] == "hijack_state" && frame.get("owner") == Some(&json!(whose))
}

fn is_data(frame: &Object) -> bool {
    frame["type"] == "term"
}

/// The next frame that is `wanted`.
async fn find(peer: &mut Peer, wanted: impl Fn(&Object) -> bool) -> Object {
    loop {
        let frame = peer.next().await;
        if wanted(&frame) {
            return frame;
        }
    }
}

/// Everything that comes within [`QUIET`].
async fn listen(peer: &mut Peer) -> Vec<Object> {
    let mut heard = Vec::new();
    let listening = async {
        while let Ok(frame) = peer.try_next().await {
            heard.push(frame);
        }
    };
    let _ = tokio::time::timeout(QUIET, listening).await;
    heard
}

/// The terminal data that comes within [`QUIET`].
async fn delivered(peer: &mut Peer) -> Vec<Value> {
    let heard = listen(peer).await.into_iter();
    heard.filter(is_data).map(|f| f["data"].clone()).collect()
}

async fn take_over(owner: &mut Peer, worker: &mut Peer) {
    owner.send(json!({"type": "hijack_request"})).await;
    worker.action("pause").await;
    find(owner, |f| is_held_by(f, "me")).await;
}

/// Whether `peer` still holds the session.
async fn still_owner(peer: &mut Peer) -> bool {
    peer.send(json!({"type": "heartbeat"})).await;
    let heard = peer.heard().await;
    heard.iter().any(|frame| frame["type"] == "heartbeat_ack")
}

/// What a resume is answered with.
async fn resume(peer: &mut Peer, token: &Value) -> Vec<Object> {
    peer.send(json!({"type": "resume", "token": token})).await;
    peer.heard().await
}

fn is_resumed(heard: &[Object]) -> bool {
    let resumed =
        |frame: &Object| frame["type"] == "hello" && frame.get("resumed") == Some(&json!(true));
    heard.iter().any(resumed)
}

/// Sends `message` in fragments and counts what `receiver` got of it before
/// the last one and after.
async fn in_fragments(
    sender: &mut Peer,
    kind: Data,
    message: &[u8],
    count: usize,
    receiver: &mut Peer,
    payload: &str,
) -> (usize, usize) {
    let size = message.len().div_ceil(count);
    let mut before = 0;
    let parts: Vec<&[u8]> = message.chunks(size).collect();
    assert_eq!(parts.len(), count);
    for (index, part) in parts.into_iter().enumerate() {
        let last = index + 1 == count;
        if last {
            before = arrivals(&listen(receiver).await, payload);
        }
        let code = if index == 0 { kind } else { Data::Continue };
        let frame = Frame::message(part.to_vec(), OpCode::Data(code), last);
        sender.socket.send(Message::Frame(frame)).await.unwrap();
    }
    find(receiver, |f| is_data(f) && f["data"] == payload).await;
    let after = 1 + arrivals(&listen(receiver).await, payload);
    (before, after)
}

fn arrivals(heard: &[Object], payload: &str) -> usize {
    let matching = heard.iter().filter(|f| is_data(f) && f["data"] == payload);
    matching.count()
}

/// Whether a message ends its connection and reaches nobody.
async fn is_refused(sender: &mut Peer, kind: Data, message: Vec<u8>, receiver: &mut Peer) -> bool {
    let frame = Frame::message(message, OpCode::Data(kind), true);
    // The server may hang up before it has read it all, and then its reason
    // may be lost too.
    let _ = sender.socket.send(Message::Frame(frame)).await;
    let end = sender.end().await;
    let told = end.is_none_or(|(code, _)| code == 1009);
    told && delivered(receiver).await.is_empty()
}

async fn fragments(input: &Value) -> Value {
    let server = serve(Setup::new(), input).await;
    let id = string(&input["worker_id"]);
    let payload = string(&input["payload"]);
    let count = usize::try_from(input["fragment_count"].as_u64().unwrap()).unwrap();
    let size = usize::try_from(input["oversized_bytes"].as_u64().unwrap()).unwrap();
    let oversized = "X".repeat(size);
    let transport = string(&input["transport"]);
    let (counts, refused);
    if transport == "browser" {
        let mut worker = worker(&server, id).await;
        let (mut browser, _) = browser(&server, id, &server.tokens.admin).await;
        take_over(&mut browser, &mut worker).await;
        let frame = encode_message(&object(json!({"type": "input", "data": payload})));
        let frame = frame.as_bytes();
        counts = in_fragments(&mut browser, Data::Text, frame, count, &mut worker, payload).await;
        let frame = encode_message(&object(json!({"type": "input", "data": oversized})));
        let kind = Data::Text;
        refused = is_refused(&mut browser, kind, frame.into_bytes(), &mut worker).await;
    } else {
        let tunnel = transport == "tunnel";
        let mut sender = if tunnel {
            let path = format!("/tunnel/{id}");
            Peer::new(server.websocket(&path, WORKER_TOKEN).await.unwrap())
        } else {
            worker(&server, id).await
        };
        eventually("the sender is there", || hub(&server).has_worker_socket(id)).await;
        let (mut browser, _) = browser(&server, id, &server.tokens.admin).await;
        let kind = if tunnel { Data::Binary } else { Data::Text };
        let encode = |text: &str| {
            if tunnel {
                encode_frame(CHANNEL_DATA, text.as_bytes(), FLAG_DATA)
            } else {
                text.as_bytes().to_vec()
            }
        };
        let message = encode(payload);
        counts = in_fragments(&mut sender, kind, &message, count, &mut browser, payload).await;
        let message = encode(&oversized);
        refused = is_refused(&mut sender, kind, message, &mut browser).await;
    }
    server.stop().await;
    json!({
        "route": format!("{transport}_websocket"), "status_code": 101, "fragment_count": count,
        "pre_final_actions": counts.0, "post_final_actions": counts.1,
        "oversized_refused": refused, "delivered_payloads": [payload],
    })
}

fn screen(text: &str) -> Value {
    json!({
        "type": "snapshot", "screen": text, "cols": 80, "rows": 24,
        "cursor": {"x": text.len(), "y": 0}, "ts": 1.0,
    })
}

/// Where [`FailsOnce`] is.
const UNASKED: u8 = 0;
const SHOWING: u8 = 1;
const SHOWN: u8 = 2;
const FAILED: u8 = 3;

/// Lets a browser register and then fails its setup, once.
///
/// It is asked first about the screen that greets the browser, which is
/// registered by then, and shows a newer one, which the browser is to be told
/// of once it has been greeted. Asked about that, it fails.
#[derive(Default)]
struct FailsOnce {
    stage: AtomicU8,
    hub: OnceLock<TermHub>,
}

#[async_trait]
impl OutputPolicyGate for FailsOnce {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let advance = |from, to| {
            let order = Ordering::SeqCst;
            self.stage.compare_exchange(from, to, order, order).is_ok()
        };
        if advance(UNASKED, SHOWING) {
            let hub = self.hub.get().unwrap();
            let screen = object(screen("$ ls"));
            hub.broadcast(&context.worker_id, &screen).await.unwrap();
            assert!(advance(SHOWING, SHOWN));
        } else if advance(SHOWN, FAILED) {
            return Err(PolicyGateError("injected setup failure".to_owned()));
        }
        Ok(Vec::new())
    }
}

/// A browser that got in, once there is room for it.
async fn admitted(server: &TestServer, path: &str, token: &str) -> Peer {
    let trying = async {
        loop {
            let mut peer = Peer::new(server.websocket(path, token).await.unwrap());
            if peer.try_next().await.is_ok() {
                return peer;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    server_support::within(trying).await
}

async fn quota(input: &Value) -> Value {
    let limit = input["limit"].as_i64().unwrap();
    let gate = Arc::new(FailsOnce::default());
    let policy = Arc::clone(&gate);
    let setup = Setup::new()
        .config(|config| config.max_connections_per_principal = limit)
        .hub(|hub| hub.output_policy_gate = Some(policy));
    let server = serve(setup, input).await;
    assert!(gate.hub.set(hub(&server)).is_ok());
    let id = string(&input["worker_id"]);
    let mut worker = worker(&server, id).await;
    worker.send(screen("$ ")).await;
    let there = || {
        events(&server, id)
            .iter()
            .any(|(kind, _)| kind == "snapshot")
    };
    eventually("the screen", there).await;

    let caller = admin(&input["principal"]);
    let path = format!("/ws/browser/{id}/term");
    let mut failed = Peer::new(server.websocket(&path, &caller).await.unwrap());
    let greeted = failed.next().await["type"] == "hello";
    let undone = failed.end().await.is_some_and(|(code, _)| code == 1011);
    let mut first = admitted(&server, &path, &caller).await;
    first.heard().await;
    let rolled_back = greeted && undone && gate.stage.load(Ordering::SeqCst) == FAILED;

    let mut rejected = Peer::new(server.websocket(&path, &caller).await.unwrap());
    let (code, reason) = rejected.end().await.unwrap();
    first.close().await;
    let mut again = admitted(&server, &path, &caller).await;
    again.heard().await;
    server.stop().await;
    json!({
        "route": "browser_websocket", "status_code": code, "error": reason.replace(' ', "_"),
        "accepted_connections": 2, "rejected_connections": 1, "quota_recovered": true,
        "setup_rollback_verified": rolled_back,
    })
}

/// A policy engine with one answer, and a server that asks it.
async fn governed(input: &Value, status: u16, answer: Value) -> (Receiver, TestServer) {
    let engine = Receiver::start(move |_| {
        let body = Body::from(answer.to_string());
        Response::builder().status(status).body(body).unwrap()
    })
    .await;
    let url = engine.url("/policy");
    let setup = Setup::new().config(|config| {
        config.governance.policy_webhook_url = Some(url);
        config.governance.policy_webhook_secret = Some(Secret::from(POLICY_SECRET));
    });
    (engine, serve(setup, input).await)
}

async fn governance(input: &Value) -> Value {
    let decision = string(&input["decision"]);
    let status = if decision == "unavailable" { 503 } else { 200 };
    let (mut engine, server) = governed(input, status, json!({"action": decision})).await;
    let id = string(&input["worker_id"]);
    let payload = string(&input["payload"]);
    let line = format!("{payload}\n");
    let mut worker = worker(&server, id).await;
    let (mut browser, _) = browser(&server, id, &server.tokens.admin).await;
    take_over(&mut browser, &mut worker).await;
    browser.send(json!({"type": "input", "data": line})).await;
    let heard = browser.heard().await;
    let refused = heard.iter().find(|frame| frame["type"] == "error");
    let typed = delivered(&mut worker).await;
    let asked = engine.next().await;
    let signed = verify_webhook_signature(
        POLICY_SECRET,
        asked.body.as_bytes(),
        asked.header("x-uterm-signature"),
        asked.header("x-uterm-timestamp"),
        hub(&server).clock().wall(),
    );
    server.stop().await;
    let mut error = None;
    if let Some(refused) = refused {
        let told = format!("Command part blocked by policy: {line}");
        assert_eq!(refused["message"], told);
        assert_eq!(typed, Vec::<Value>::new());
        error = Some(match decision {
            "unavailable" => "governance_unavailable",
            _ => "policy_denied",
        });
    }
    let typed: Vec<&str> = typed.iter().map(|data| string(data).trim_end()).collect();
    json!({
        "route": "browser_websocket", "status_code": 101, "error": error,
        "policy_decision": (refused.is_some() != (decision == "allow")).then_some(decision),
        "signed_request": signed, "delivered_payloads": typed,
    })
}

async fn resuming(input: &Value) -> Value {
    let server = serve(Setup::new(), input).await;
    let id = string(&input["worker_id"]);
    let caller = admin(&input["principal"]);
    let mut worker = worker(&server, id).await;
    let (mut original, hello) = browser(&server, id, &caller).await;
    let token = &hello["resume_token"];
    take_over(&mut original, &mut worker).await;
    original.close().await;
    worker.action("resume").await;
    let seen = if input["case"] == "current_owner" {
        let (mut back, _) = browser(&server, id, &caller).await;
        let resumed = is_resumed(&resume(&mut back, token).await);
        worker.action("pause").await;
        let restored = still_owner(&mut back).await;
        let (mut replay, _) = browser(&server, id, &caller).await;
        let replayed = is_resumed(&resume(&mut replay, token).await);
        json!({
            "resume_succeeded": resumed, "ownership_restored": restored,
            "replay_rejected": !replayed,
        })
    } else {
        let successor = admin(&input["competing_principal"]);
        let (mut successor, _) = browser(&server, id, &successor).await;
        take_over(&mut successor, &mut worker).await;
        let (mut stale, _) = browser(&server, id, &caller).await;
        let resumed = is_resumed(&resume(&mut stale, token).await);
        let kept = still_owner(&mut successor).await && !still_owner(&mut stale).await;
        json!({"resume_succeeded": resumed, "competing_owner_preserved": kept})
    };
    server.stop().await;
    websocket(seen)
}

/// `fields` of what happened on an open browser connection.
fn websocket(fields: Value) -> Value {
    let mut seen = object(fields);
    seen.insert("route".to_owned(), json!("browser_websocket"));
    seen.insert("status_code".to_owned(), json!(101));
    Value::Object(seen)
}

async fn step_by_another(input: &Value) -> Value {
    let server = serve(Setup::new(), input).await;
    let id = string(&input["worker_id"]);
    let mut worker = worker(&server, id).await;
    let (mut owner, _) = browser(&server, id, &admin(&input["owner"])).await;
    let (mut other, _) = browser(&server, id, &admin(&input["non_owner"])).await;
    take_over(&mut owner, &mut worker).await;
    other.send(json!({"type": "hijack_step"})).await;
    other.heard().await;
    let heard = listen(&mut worker).await;
    let stepped = heard
        .iter()
        .any(|f| f.get("action") == Some(&json!("step")));
    let kept = still_owner(&mut owner).await;
    // The owner's own step does reach the worker.
    owner.send(json!({"type": "hijack_step"})).await;
    worker.action("step").await;
    server.stop().await;
    websocket(json!({"non_owner_refused": !stepped && kept}))
}

async fn handoff(input: &Value) -> Value {
    let server = serve(Setup::new(), input).await;
    let id = string(&input["worker_id"]);
    let payload = &input["payload"];
    let typing = json!({"type": "input", "data": payload});
    let mut worker = worker(&server, id).await;
    let (mut outgoing, _) = browser(&server, id, &admin(&input["outgoing_owner"])).await;
    take_over(&mut outgoing, &mut worker).await;
    let (mut incoming, _) = browser(&server, id, &admin(&input["incoming_owner"])).await;
    outgoing.send(json!({"type": "hijack_release"})).await;
    worker.action("resume").await;
    let released = |f: &Object| f["type"] == "hijack_state" && f["hijacked"] == json!(false);
    let released = find(&mut outgoing, released).await;
    let released = released.get("owner").is_none_or(Value::is_null);
    take_over(&mut incoming, &mut worker).await;
    find(&mut outgoing, |f| is_held_by(f, "other")).await;

    outgoing.send(typing.clone()).await;
    outgoing.heard().await;
    let stale = delivered(&mut worker).await;
    incoming.send(typing).await;
    let accepted = find(&mut worker, is_data).await["data"].clone();
    let mut all = stale.clone();
    all.push(accepted.clone());
    all.extend(delivered(&mut worker).await);
    server.stop().await;
    websocket(json!({
        "handoff_completed": released, "stale_owner_refused": stale.is_empty(),
        "successor_owner_accepted": accepted == *payload, "delivered_payloads": all,
    }))
}

async fn late_approval(input: &Value) -> Value {
    // Already too late when it is held, so nothing here depends on time.
    let hold = json!({"action": "hold", "timeout_s": 0});
    let (_engine, server) = governed(input, 200, hold).await;
    let id = string(&input["worker_id"]);
    let mut worker = worker(&server, id).await;
    let (mut browser, _) = browser(&server, id, &server.tokens.admin).await;
    take_over(&mut browser, &mut worker).await;
    let line = format!("{}\n", string(&input["payload"]));
    browser.send(json!({"type": "input", "data": line})).await;
    let held = browser.until("approval_pending").await["request_id"].clone();
    let approver = admin(&input["principal"]);
    let path = format!("/api/approvals/{}/approve", string(&held));
    let reply = server.send("POST", &path, &approver, None).await;
    let listed = server.get("/api/approvals", &approver).await.json();
    let waits = |request: &Value| request["id"] == held;
    let waits = listed.as_array().unwrap().iter().any(waits);
    let resolved = |f: &Object| f["type"] == "approval_resolved" && f["request_id"] == held;
    let outcome = find(&mut browser, resolved).await["outcome"].clone();
    let typed = delivered(&mut worker).await;
    server.stop().await;
    let detail = reply.json()["detail"].clone();
    let error = match string(&detail) {
        "Approval request is not pending" => "approval_not_pending",
        other => other,
    };
    json!({
        "route": "http", "status_code": reply.status, "error": error,
        "approval_expired": outcome == "timeout" && !waits,
        "late_approval_refused": reply.status == 400 && typed.is_empty(),
        "delivered_payloads": typed,
    })
}

#[tokio::test]
async fn session_lifecycle_security_scenarios() {
    let name = "session_lifecycle_security_scenarios";
    let contract = Contract::load(name, "SESSION_LIFECYCLE_SCENARIO");
    // Each has a server of its own, so they do not wait for one another.
    let observed = contract.scenarios().map(|scenario| async {
        let input = &scenario["input"];
        let seen = match string(&input["operation"]) {
            "fragment_message" => fragments(input).await,
            "browser_quota" => quota(input).await,
            "governed_input" => governance(input).await,
            "resume_ownership" => resuming(input).await,
            "non_owner_hijack_step" => step_by_another(input).await,
            "owner_handoff" => handoff(input).await,
            "approval_expiry" => late_approval(input).await,
            other => panic!("no such operation: {other}"),
        };
        contract.observe(scenario, seen)
    });
    contract.report(&join_all(observed).await);
}
