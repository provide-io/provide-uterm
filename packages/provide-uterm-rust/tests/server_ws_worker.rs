// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The worker WebSocket.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;

use proptest::prelude::*;
use provide_uterm::hub::DefaultRulesOutputPolicyGate;
use provide_uterm::server::encode_message;
use provide_uterm::serverconfig::InvalidFramePolicy;
use serde_json::{json, Value};
use server_support::{golden, object, WORKER_TOKEN};
use server_ws_kit::{
    browser, events, eventually, hub, metric, worker, Censor, Peer, Setup, HIDDEN, SECRET,
};

const PATH: &str = "/ws/worker/s/term";

/// Being somebody is not enough: a worker shows the workers' token.
#[tokio::test]
async fn a_user_is_no_worker() {
    let server = Setup::new().start().await;
    for token in [&server.tokens.admin, &server.tokens.viewer] {
        let (status, body) = server.websocket(PATH, token).await.unwrap_err();
        assert_eq!(
            (status, body.as_str()),
            (401, r#"{"detail":"authentication required"}"#)
        );
    }
    assert_eq!(metric(&server, "auth_failures_ws_total"), 2);
    assert!(!hub(&server).registry().contains("s"));
    let refused = server.websocket(PATH, &format!("{WORKER_TOKEN}x")).await;
    assert_eq!(refused.unwrap_err().0, 401);
    let refused = server
        .websocket("/ws/worker/a%20b/term", WORKER_TOKEN)
        .await;
    assert_eq!(refused.unwrap_err().0, 422);
    server.stop().await;
}

#[tokio::test]
async fn output_reaches_browsers_and_the_timeline() {
    let server = Setup::new().start().await;
    let (mut watcher, hello) = browser(&server, "s", &server.tokens.viewer).await;
    assert_eq!(hello["worker_online"], false);
    let mut worker = worker(&server, "s").await;
    assert_eq!(watcher.until("worker_connected").await["worker_id"], "s");

    worker.raw("hello \u{1b}[31mred").await;
    assert_eq!(watcher.until("term").await["data"], "hello \u{1b}[31mred");
    worker
        .send(json!({"type": "analysis", "formatted": "all well", "raw": null, "ts": 5}))
        .await;
    let analysis = watcher.until("analysis").await;
    assert_eq!(
        Value::Object(analysis),
        json!({"type": "analysis", "formatted": "all well", "raw": null, "ts": 5.0})
    );
    worker
        .send(json!({"type": "status", "state": "idle", "ts": 7}))
        .await;
    let status = json!({"type": "status", "state": "idle", "ts": 7});
    assert_eq!(Value::Object(watcher.until("status").await), status);
    // Neither is a worker's to send.
    worker.send(json!({"type": "hello", "role": "admin"})).await;
    worker.send(json!({"nothing": 1})).await;
    worker.raw("done").await;
    assert_eq!(watcher.next().await["data"], "done");

    let timeline = events(&server, "s");
    assert!(timeline.contains(&("term".to_owned(), json!({"data": "done"}))));
    assert!(timeline.contains(&("worker_status".to_owned(), json!({"status": status}))));

    worker.close().await;
    assert_eq!(watcher.until("worker_disconnected").await["worker_id"], "s");
    assert_eq!(metric(&server, "ws_disconnect_worker_total"), 1);
    server.stop().await;
}

/// A snapshot is rebuilt from the fields it may have, with the reference's
/// defaults and coercions.
#[tokio::test]
async fn snapshots_are_rebuilt() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    worker
        .send(json!({
            "type": "snapshot", "screen": 7, "cursor": {"x": "3", "y": 2.0}, "cols": "132",
            "rows": 0, "cursor_at_end": 0, "prompt_detected": {"prompt_id": "sh"}, "ts": "12.5",
            "chunks_read": 4, "bytes_read": "many", "smuggled": true,
        }))
        .await;
    let mut snapshot = watcher.until("snapshot").await;
    let seq = snapshot.remove("event_seq").unwrap();
    // It is an event of the session too, which a watch or a webhook that looks
    // for a text on the screen waits for.
    let timeline = events(&server, "s");
    let (_, event) = timeline
        .iter()
        .find(|(kind, _)| kind == "snapshot")
        .unwrap();
    assert!(seq.is_u64() && event["event_seq"] == seq);
    assert_eq!(
        (&event["screen"], &event["prompt_id"]),
        (&json!("7"), &json!("sh"))
    );
    assert_eq!(
        Value::Object(snapshot),
        json!({
            "type": "snapshot", "screen": "7", "cursor": {"x": 3, "y": 2}, "cols": 132,
            "rows": 25, "screen_hash": "", "cursor_at_end": false, "has_trailing_space": false,
            "prompt_detected": {"prompt_id": "sh"}, "raw_tail": null, "ts": 12.5,
            "chunks_read": 4, "bytes_read": null,
        })
    );
    worker.send(json!({"type": "snapshot"})).await;
    let snapshot = watcher.until("snapshot").await;
    assert_eq!(snapshot["cursor"], json!({"x": 0, "y": 0}));
    assert_eq!(
        (&snapshot["cols"], &snapshot["cursor_at_end"]),
        (&json!(80), &json!(true))
    );
    server.stop().await;
}

fn malformed() -> [Value; 5] {
    [
        json!({"type": "snapshot", "cursor": {"x": "abc", "y": 0}}),
        json!({"type": "snapshot", "cursor": null}),
        json!({"type": "snapshot", "cursor": {"x": 1.5}}),
        json!({"type": "snapshot", "prompt_detected": "yes"}),
        json!({"type": "snapshot", "raw_tail": 5}),
    ]
}

/// One bad frame costs neither the worker nor its browsers anything.
#[tokio::test]
async fn malformed_frames_are_dropped() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    for frame in malformed() {
        worker.send(frame).await;
    }
    worker.raw("alive").await;
    assert_eq!(watcher.next().await["data"], "alive");
    assert_eq!(metric(&server, "ws_worker_frame_invalid_total"), 5);
    server.stop().await;
}

#[tokio::test]
async fn malformed_frames_may_be_refused() {
    let refusing = |config: &mut provide_uterm::serverconfig::UtermServerConfig| {
        config.worker_frame_on_invalid = InvalidFramePolicy::Reject;
    };
    let server = Setup::new().config(refusing).start().await;
    let mut worker = worker(&server, "s").await;
    worker.send(malformed()[0].clone()).await;
    let error = json!({"type": "error", "reason": "invalid_frame"});
    assert_eq!(Value::Object(worker.next().await), error);
    assert_eq!(worker.end().await, Some((1003, "invalid_frame".to_owned())));
    server.stop().await;
}

/// A stream that lost its framing cannot be read on.
#[tokio::test]
async fn broken_framing_ends_the_connection() {
    let server = Setup::new().start().await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    let infinite = r#"{"type":"status","load":1e999}"#;
    for frame in [
        "\u{10}\u{2}zzzzzzzz:{}".to_owned(),
        // Nobody could read it if it were passed on.
        format!("\u{10}\u{2}{:08x}:{infinite}", infinite.len()),
    ] {
        let mut worker = worker(&server, "s").await;
        worker.raw(&frame).await;
        let (code, reason) = worker.end().await.unwrap();
        assert_eq!(code, 1003);
        assert_ne!(reason.len(), 0);
        watcher.until("worker_disconnected").await;
        eventually("the worker to go", || !hub(&server).has_worker_socket("s")).await;
    }
    server.stop().await;
}

#[tokio::test]
async fn too_large_a_message_ends_the_connection() {
    let server = Setup::new()
        .hub(|hub| hub.max_ws_message_bytes = 2048)
        .start()
        .await;
    let mut worker = worker(&server, "s").await;
    worker.raw(&"x".repeat(2049)).await;
    if let Some((code, _)) = worker.end().await {
        assert_eq!(code, 1009);
    }
    eventually("the worker to go", || !hub(&server).has_worker_socket("s")).await;
    server.stop().await;
}

#[tokio::test]
async fn hellos_match_the_reference() {
    let server = Setup::new().start().await;
    let hellos = golden("workerhello")["hellos"].clone();
    let hellos = hellos.as_array().unwrap();
    assert!(hellos.len() > 20);
    for case in hellos {
        let mut peer = worker(&server, "s").await;
        let mut hello = case["hello"].clone();
        hello["type"] = "worker_hello".into();
        peer.send(hello).await;
        if case["selected"].is_null() {
            let error = Value::Object(peer.next().await);
            assert_eq!(error["reason"], "protocol_mismatch", "{}", case["name"]);
            assert_eq!(error["client_min"], case["client_min"], "{}", case["name"]);
            assert_eq!(error["client_max"], case["client_max"], "{}", case["name"]);
            assert_eq!(
                peer.end().await,
                Some((1002, "protocol_mismatch".to_owned())),
                "{}",
                case["name"]
            );
        } else {
            peer.raw("still here").await;
            let heard = || events(&server, "s").iter().any(|(kind, _)| kind == "term");
            eventually("the worker to be heard", heard).await;
            peer.close().await;
        }
        eventually("the worker to go", || {
            !hub(&server).registry().contains("s")
        })
        .await;
    }
    server.stop().await;
}

#[tokio::test]
async fn a_worker_says_who_may_type() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut watcher, hello) = browser(&server, "s", &server.tokens.viewer).await;
    assert_eq!(hello["input_mode"], "hijack");
    worker
        .send(json!({"type": "worker_hello", "input_mode": "sideways"}))
        .await;
    worker
        .send(json!({"type": "worker_hello", "input_mode": "open"}))
        .await;
    assert_eq!(watcher.until("hijack_state").await["input_mode"], "open");
    server.stop().await;
}

/// It may come back, unlike one that was replaced.
#[tokio::test]
async fn a_worker_that_was_disconnected_is_closed_as_usual() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    assert_eq!(hub(&server).disconnect_worker("s").await, Ok(true));
    let _ = worker.socket.send_text("stale").await;
    assert_eq!(worker.end().await, Some((1000, String::new())));
    server.stop().await;
}

/// One connection per worker: a new one takes over and the old one ends.
#[tokio::test]
async fn a_new_connection_replaces_the_old() {
    let server = Setup::new().start().await;
    let mut old = worker(&server, "s").await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    admin.send(json!({"type": "hijack_request"})).await;
    old.action("pause").await;
    assert_eq!(admin.until("hijack_state").await["owner"], "me");

    let socket = server.websocket("/ws/worker/s/term", WORKER_TOKEN).await;
    let mut new = Peer::new(socket.unwrap());
    // The new process is held as the old one was, and learns that first of all.
    let first = new.next().await;
    assert_eq!(
        (&first["action"], &first["owner"]),
        (&json!("pause"), &json!("dashboard"))
    );
    // The old one says nothing, and is told at once all the same.
    let reason = "another connection of this worker took over".to_owned();
    assert_eq!(old.end().await, Some((4409, reason)));
    new.raw("fresh").await;
    assert_eq!(admin.until("term").await["data"], "fresh");
    assert!(hub(&server).has_worker_socket("s"));
    server.stop().await;
}

trait SendText {
    async fn send_text(&mut self, text: &str) -> Result<(), tokio_tungstenite::tungstenite::Error>;
}

impl SendText for tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    async fn send_text(&mut self, text: &str) -> Result<(), tokio_tungstenite::tungstenite::Error> {
        use futures_util::SinkExt as _;
        self.send(tokio_tungstenite::tungstenite::Message::Text(text.into()))
            .await
    }
}

#[tokio::test]
async fn a_worker_that_leaves_ends_the_hijack() {
    let server = Setup::new().start().await;
    let mut peer = worker(&server, "s").await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    admin.send(json!({"type": "hijack_request"})).await;
    peer.action("pause").await;
    admin.until("hijack_state").await;
    peer.close().await;
    admin.until("worker_disconnected").await;
    assert_eq!(admin.until("hijack_state").await["hijacked"], false);
    server.stop().await;
}

/// Nobody has to ask: a lapsed lease ends while the worker is connected, and
/// cannot be extended afterwards.
#[tokio::test]
async fn lapsed_leases_end_by_themselves() {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup.start().await;
    let mut worker = worker(&server, "s").await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    admin.send(json!({"type": "hijack_request"})).await;
    worker.action("pause").await;
    assert_eq!(admin.until("hijack_state").await["owner"], "me");

    clock.set_monotonic(46.0);
    admin.send(json!({"type": "heartbeat"})).await;
    let mut heard = admin.heard().await;
    assert!(heard.iter().all(|frame| frame["type"] != "heartbeat_ack"));
    worker.action("resume").await;
    if !heard.iter().any(|frame| frame["type"] == "hijack_state") {
        heard = vec![admin.until("hijack_state").await];
    }
    assert_eq!(heard.last().unwrap()["hijacked"], false);
    server.stop().await;
}

#[tokio::test]
async fn silent_peers_are_dropped() {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup.hub(|hub| hub.ws_idle_timeout_s = 60.0).start().await;
    let mut worker = worker(&server, "s").await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    clock.set_monotonic(59.0);
    // Heard again, the worker has another minute.
    worker.raw("x").await;
    watcher.until("term").await;
    clock.set_monotonic(61.0);
    assert_eq!(watcher.end().await, Some((1000, String::new())));
    clock.set_monotonic(120.0);
    assert_eq!(worker.end().await, Some((1000, String::new())));
    eventually("both to go", || !hub(&server).registry().contains("s")).await;
    server.stop().await;
}

#[tokio::test]
async fn a_full_hub_takes_no_more_workers() {
    let server = Setup::new().hub(|hub| hub.max_workers = 1).start().await;
    let _first = worker(&server, "s").await;
    let socket = server
        .websocket("/ws/worker/other/term", WORKER_TOKEN)
        .await;
    let refusal = (1008, "worker capacity exceeded".to_owned());
    assert_eq!(Peer::new(socket.unwrap()).end().await, Some(refusal));
    assert!(!hub(&server).registry().contains("other"));
    server.stop().await;
}

#[tokio::test]
async fn stopping_says_so() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
    let ends = async { tokio::join!(worker.end(), watcher.end()) };
    let (ends, ()) = tokio::join!(ends, server.stop());
    let stopping = Some((1012, "server shutting down".to_owned()));
    assert_eq!(ends, (stopping.clone(), stopping));
}

/// Each browser reads what its role may, live and from the start.
#[tokio::test]
async fn output_is_redacted_for_each_reader() {
    let server = Setup::new()
        .hub(|hub| hub.output_policy_gate = Some(Arc::new(Censor)))
        .start()
        .await;
    let mut worker = worker(&server, "s").await;
    let (mut viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    let secret = format!("password {SECRET}");
    let hidden = format!("password {HIDDEN}");

    worker.raw(&secret).await;
    assert_eq!(viewer.until("term").await["data"], hidden.as_str());
    assert_eq!(admin.until("term").await["data"], secret.as_str());
    worker
        .send(json!({"type": "snapshot", "screen": secret, "raw_tail": secret}))
        .await;
    let snapshot = viewer.until("snapshot").await;
    assert_eq!(snapshot["screen"], hidden.as_str());
    assert_eq!(snapshot["raw_tail"], hidden.as_str());
    assert_eq!(admin.until("snapshot").await["screen"], secret.as_str());

    // Those who come later start with the stored screen.
    let (mut late_viewer, _) = browser(&server, "s", &server.tokens.viewer).await;
    let (mut late_admin, _) = browser(&server, "s", &server.tokens.admin).await;
    let first = late_viewer.until("snapshot").await;
    assert!(!json!(first).to_string().contains(SECRET), "{first:?}");
    assert_eq!(first["screen"], hidden.as_str());
    assert_eq!(
        late_admin.until("snapshot").await["screen"],
        secret.as_str()
    );
    server.stop().await;
}

#[derive(Debug, Clone)]
enum Sent {
    Raw(String),
    Frame(Value),
}

fn anything() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "[a-z0-9é ]{0,6}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::vec(("[xy]|min|max", inner), 0..4)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn sent() -> impl Strategy<Value = Sent> {
    let kinds = [
        "snapshot",
        "analysis",
        "status",
        "worker_hello",
        "term",
        "x",
    ];
    let fields = [
        "screen",
        "cursor",
        "cols",
        "rows",
        "raw_tail",
        "prompt_detected",
        "ts",
        "protocol",
        "protocol_version",
        "input_mode",
        "formatted",
        "raw",
        "chunks_read",
    ];
    let frame = (
        prop::sample::select(kinds.to_vec()),
        prop::collection::vec((prop::sample::select(fields.to_vec()), anything()), 0..6),
    );
    prop_oneof![
        "[a-z\u{10}\u{2}:0-9{}]{0,20}".prop_map(Sent::Raw),
        frame.prop_map(|(kind, fields)| {
            let mut frame = json!({"type": kind});
            for (key, value) in fields {
                frame[key] = value;
            }
            Sent::Frame(frame)
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever a worker sends, either it is still served afterwards or its
    /// connection was closed with a reason and forgotten.
    #[test]
    fn no_frame_breaks_the_server(frames in prop::collection::vec(sent(), 1..8)) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let server = Setup::new()
                .hub(|hub| hub.output_policy_gate = Some(Arc::new(DefaultRulesOutputPolicyGate)))
                .start()
                .await;
            let mut worker = worker(&server, "s").await;
            let (mut watcher, _) = browser(&server, "s", &server.tokens.viewer).await;
            for frame in frames {
                let text = match frame {
                    Sent::Raw(text) => text,
                    Sent::Frame(frame) => provide_uterm::server::encode_message(
                        frame.as_object().unwrap(),
                    ),
                };
                let _ = worker.socket.send_text(&text).await;
            }
            // A whole frame, or the rest of an unfinished one.
            let _ = worker.socket.send_text("end of test").await;
            let _ = worker.socket.close(None).await;
            let code = worker.end().await.map_or(1000, |(code, _)| code);
            assert!([1000, 1002, 1003, 1005].contains(&code), "{code}");
            watcher.until("worker_disconnected").await;
            eventually("the worker to go", || !hub(&server).has_worker_socket("s")).await;
            tokio::join!(watcher.end(), server.stop());
        });
    }
}

#[tokio::test]
async fn a_worker_that_was_told_goodbye_is_not_heard() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut viewer, _) = browser(&server, "s", &server.tokens.operator).await;
    let hello = json!({"type": "worker_hello", "protocol": {"min": 99, "max": 99}});
    let farewell = encode_message(&object(hello)) + "one last word";
    worker.raw(&farewell).await;
    assert_eq!(worker.end().await.map(|(code, _)| code), Some(1002));
    loop {
        let frame = viewer.next().await;
        assert_ne!(frame["type"], "term");
        if frame["type"] == "worker_disconnected" {
            break;
        }
    }
}

#[tokio::test]
async fn the_joining_browser_alone_sees_the_fresh_screen() {
    let server = Setup::new()
        .hub(|hub| hub.output_policy_gate = Some(Arc::new(Censor)))
        .start()
        .await;
    let (mut here, _) = browser(&server, "s", &server.tokens.admin).await;
    let mut source = worker(&server, "s").await;
    source.send(json!({"type":"snapshot","screen":"old"})).await;
    here.until("snapshot").await;
    let (mut late, _) = browser(&server, "s", &server.tokens.viewer).await;
    assert_eq!(late.until("snapshot").await["screen"], "old");
    let question = source.until("snapshot_req").await;
    assert!(question["req_id"].as_str().unwrap().starts_with("join:"));
    source
        .send(json!({"type":"snapshot","screen":SECRET,"req_id":question["req_id"]}))
        .await;
    source.raw("next").await;
    let answer = late.until_any(&["snapshot", "term"]).await;
    assert_eq!(answer["screen"], HIDDEN);
    assert!(!answer.contains_key("req_id"));
    assert!(!answer.contains_key("event_seq"));
    assert_eq!(late.until_any(&["snapshot", "term"]).await["data"], "next");
    loop {
        let frame = here.next().await;
        assert_ne!(frame["type"], "snapshot");
        if frame["type"] == "term" {
            break;
        }
    }
    server.stop().await;
}
