// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whole connections: greeting, traffic, reconnecting, stopping.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::json;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use super::hub::{object, soon, until, FakeHub, FakeSession, FakeWorker, WAIT};
use crate::bridge::worker_link::Outbound;
use crate::bridge::{lock, BoxError, BridgeConfig, Session, TermBridge, Worker};
use crate::controlchannel::Chunk;

/// The Go `TestTermBridgeEndToEnd`.
#[tokio::test]
async fn a_connection_carries_everything() {
    let hub = FakeHub::new().await;
    let screen = json!({"screen": "HELLO", "cols": 80, "rows": 25});
    let (worker, session) = FakeWorker::with(FakeSession::showing(screen));
    let bridge = hub.bridge_with(worker.clone(), |c| {
        c.resume_token = Some("seed-token".into());
        c.bearer_token = Some("worker-token".into());
        c.capabilities = object(json!({"cap": true}));
        c.heartbeat_interval = Some(Duration::from_millis(15));
    });
    bridge.start().await.unwrap();
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    assert_eq!(peer.path, "/ws/worker/w1/term");
    assert_eq!(peer.authorization, "Bearer worker-token");
    let Chunk::Control(hello) = peer.next().await else {
        panic!("the hello comes first");
    };
    assert_eq!(hello["type"], "worker_hello");
    assert_eq!(hello["capabilities"], json!({"cap": true}));
    let Chunk::Control(resume) = peer.next().await else {
        panic!("then the resume");
    };
    assert_eq!(resume["token"], "seed-token");

    peer.control(json!({"type": "snapshot_req", "req_id": "join:example"}))
        .await;
    let answer = peer.next_control("snapshot").await;
    assert_eq!(answer["screen"], "HELLO");
    assert_eq!(answer.get("req_id"), Some(&json!("join:example")));
    peer.data("ls\r").await;
    peer.socket
        .send(Message::binary(b"k\xe9".to_vec()))
        .await
        .unwrap();
    until("input", || session.keys() == ["ls\r", "k\u{e9}"]).await;
    for action in ["pause", "resume", "step"] {
        peer.control(json!({"type": "control", "action": action}))
            .await;
    }
    assert_eq!(peer.next_control("status").await["hijacked"], true);
    assert_eq!(peer.next_control("status").await["hijacked"], false);
    until("a step", || *lock(&worker.steps) == 1).await;
    peer.control(json!({"type": "session_token", "token": "tok-new"}))
        .await;
    until("the new token", || {
        bridge.resume_token().as_deref() == Some("tok-new")
    })
    .await;

    session.fire(json!({"screen": "x"}), b"screen-bytes");
    assert_eq!(peer.next_data().await, "screen-bytes");
    // Nobody asked: the change alone is due a snapshot.
    assert_eq!(peer.next_control("snapshot").await["screen"], "HELLO");
    peer.next_control("heartbeat").await;

    bridge.stop().await;
    assert!(!bridge.is_running().await);
    // Stopping leaves the worker running and closes politely.
    assert_eq!(worker.hijacks(), [true, false, false]);
    soon("the close", async {
        while let Some(Ok(message)) = peer.socket.next().await {
            if message.is_close() {
                return;
            }
        }
        panic!("the socket was dropped without a close");
    })
    .await;
}

#[tokio::test]
async fn a_burst_of_changes_is_one_snapshot() {
    let hub = FakeHub::new().await;
    let (worker, session) = FakeWorker::with(FakeSession::showing(json!({"screen": "S"})));
    let bridge = hub.bridge_with(worker, |c| c.snapshot_debounce = Duration::from_millis(100));
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    for _ in 0..5 {
        session.fire(json!({}), b"x");
    }
    for _ in 0..5 {
        assert_eq!(peer.next().await, Chunk::Data("x".into()));
    }
    peer.next_control("snapshot").await;
    session.fire(json!({"resized": true}), b"");
    peer.next_control("snapshot").await;
    session.fire(json!({}), b"end");
    // Nothing else was queued in between.
    assert_eq!(peer.next().await, Chunk::Data("end".into()));
    bridge.stop().await;
}

/// After an outage the queue can be full. The hello must still arrive, first.
#[tokio::test]
async fn the_hello_overtakes_a_full_queue() {
    let hub = FakeHub::new().await;
    let bridge = hub.bridge(Arc::default());
    while bridge.inner.offer(Outbound::Term("old".into())) {}
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    let Chunk::Control(hello) = peer.next().await else {
        panic!("queued output overtook the hello");
    };
    assert_eq!(hello["type"], "worker_hello");
    assert_eq!(peer.next().await, Chunk::Data("old".into()));
    bridge.stop().await;
}

#[tokio::test]
async fn a_lost_connection_resumes_the_worker_and_is_reopened() {
    let hub = FakeHub::new().await;
    let (worker, _session) = FakeWorker::with(FakeSession::default());
    let bridge = hub.bridge(worker.clone());
    bridge.start().await.unwrap();
    let mut first = hub.accept().await;
    first
        .control(json!({"type": "control", "action": "pause"}))
        .await;
    first.next_control("status").await;
    drop(first);
    let mut second = hub.accept().await;
    second.next_control("worker_hello").await;
    // The new hub connection learns that the worker is free.
    assert_eq!(second.next_control("status").await["hijacked"], false);
    assert_eq!(worker.hijacks(), [true, false]);
    // A malformed stream ends the connection as well.
    second.text("\u{10}\u{3}").await;
    let mut third = hub.accept().await;
    third.next_control("worker_hello").await;
    // As does a message past the limit.
    let huge = Message::text("x".repeat(1024 * 1024 + 1));
    // The bridge may hang up before all of it is written.
    let _ = third.socket.send(huge).await;
    hub.accept().await.next_control("worker_hello").await;
    bridge.stop().await;
}

#[tokio::test]
async fn a_permanent_refusal_ends_the_bridge() {
    for status in [401, 403, 404] {
        let hub = FakeHub::new().await;
        let bridge = hub.bridge(Arc::default());
        bridge.start().await.unwrap();
        hub.refuse(status).await;
        soon("the bridge to give up", async {
            while bridge.is_running().await {
                tokio::task::yield_now().await;
            }
        })
        .await;
        bridge.stop().await;
        // It can be started again, for example with a fixed hub.
        bridge.start().await.unwrap();
        hub.accept().await.next_control("worker_hello").await;
        bridge.stop().await;
    }
}

#[tokio::test]
async fn a_temporary_refusal_is_retried() {
    let hub = FakeHub::new().await;
    let bridge = hub.bridge(Arc::default());
    bridge.start().await.unwrap();
    hub.refuse(503).await;
    hub.accept().await.next_control("worker_hello").await;
    bridge.stop().await;
}

/// The delays between attempts, as the hub sees them.
#[tokio::test]
async fn a_policy_close_does_not_start_the_backoff_over() {
    let hub = FakeHub::new().await;
    let config = BridgeConfig::new(Arc::<FakeWorker>::default(), "w1", hub.url.as_str());
    // A third attempt would only come after an hour.
    let ladder = vec![Duration::from_millis(1), Duration::from_secs(3600)];
    let bridge = TermBridge::with_backoff(config, ladder).unwrap();
    bridge.start().await.unwrap();
    let refuse = || async {
        let mut peer = hub.accept().await;
        let reason = CloseFrame {
            code: 1008.into(),
            reason: "authentication required".into(),
        };
        peer.socket.close(Some(reason)).await.unwrap();
        while let Some(Ok(_)) = peer.socket.next().await {}
    };
    refuse().await;
    refuse().await;
    let third = tokio::time::timeout(Duration::from_millis(200), hub.accept_silently()).await;
    assert!(
        third.is_err(),
        "the bridge kept retrying at the first delay"
    );
    // Stopping does not wait for the delay.
    soon("the stop", bridge.stop()).await;
}

#[tokio::test]
async fn stopping_interrupts_a_dial() {
    let hub = FakeHub::new().await;
    let bridge = hub.bridge(Arc::default());
    bridge.start().await.unwrap();
    let _held = hub.accept_silently().await;
    soon("the stop", bridge.stop()).await;
}

#[tokio::test]
async fn dropping_the_bridge_disconnects_it() {
    let hub = FakeHub::new().await;
    let (worker, _session) = FakeWorker::with(FakeSession::default());
    let bridge = hub.bridge(worker.clone());
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    drop(bridge);
    soon("the close", async {
        while let Some(Ok(_)) = peer.socket.next().await {}
    })
    .await;
    assert_eq!(worker.hijacks(), [false]);
}

/// A hub that answers nothing, not even pings, is given up on.
#[tokio::test]
async fn a_silent_hub_is_abandoned() {
    let hub = FakeHub::new().await;
    let worker = Arc::<FakeWorker>::default();
    let bridge = hub.bridge(worker.clone());
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    // `peer` is held but not read, so its pongs are never sent. The paused
    // clock runs ahead whenever everything is idle.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    while worker.hijacks().is_empty() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let waited = started.elapsed().as_secs();
    assert!((39..=41).contains(&waited), "{waited}");
    drop(peer);
    bridge.stop().await;
}

/// A hub that reads and answers pings, but says nothing, is kept.
#[tokio::test]
async fn a_quiet_hub_is_kept() {
    let hub = FakeHub::new().await;
    let worker = Arc::<FakeWorker>::default();
    let mut bridge = hub.bridge(worker.clone());
    let inner = Arc::get_mut(&mut bridge.inner).unwrap();
    inner.keepalive = (Duration::from_millis(5), WAIT);
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    for _ in 0..5 {
        // Reading is what sends the pong.
        let ping = peer.socket.next().await.unwrap().unwrap();
        assert!(ping.is_ping(), "{ping:?}");
        peer.socket.flush().await.unwrap();
    }
    assert_eq!(worker.hijacks().len(), 0);
    bridge.stop().await;
}

/// A frame larger than the protocol allows would cost the connection; it is
/// left out, and what follows still arrives.
#[tokio::test]
async fn an_oversized_frame_is_left_out() {
    let hub = FakeHub::new().await;
    let bridge = hub.bridge(Arc::default());
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    let large = json!({"type": "status", "text": "x".repeat(1 << 20)});
    assert!(bridge.inner.offer(Outbound::Control(object(large))));
    assert!(bridge.inner.offer(Outbound::Term("after".into())));
    assert_eq!(peer.next().await, Chunk::Data("after".into()));
    bridge.stop().await;
}

/// A worker whose resume never returns.
struct Stuck;

impl Worker for Stuck {
    fn session(&self) -> Option<Arc<dyn Session>> {
        None
    }

    fn set_hijacked(&self, _: bool) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(std::future::pending())
    }

    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(async { Ok(()) })
    }
}

/// A worker that hangs while being resumed cannot hold the bridge open.
#[tokio::test]
async fn a_stuck_worker_does_not_stop_the_stop() {
    let hub = FakeHub::new().await;
    let config = BridgeConfig::new(Arc::new(Stuck), "w1", hub.url.as_str());
    let bridge = TermBridge::new(config).unwrap();
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    // The paused clock runs ahead whenever everything is idle.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    bridge.stop().await;
    let waited = started.elapsed().as_secs();
    assert!((10..=13).contains(&waited), "{waited}");
    assert!(!bridge.is_running().await);
}

/// Two workers of one id would displace each other for ever.
#[tokio::test]
async fn a_bridge_that_was_replaced_does_not_come_back() {
    let hub = FakeHub::new().await;
    let config = BridgeConfig::new(Arc::<FakeWorker>::default(), "w1", hub.url.as_str());
    let bridge = TermBridge::with_backoff(config, vec![Duration::from_millis(1)]).unwrap();
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    let replaced = CloseFrame {
        code: 4409.into(),
        reason: "another connection of this worker took over".into(),
    };
    peer.socket.close(Some(replaced)).await.unwrap();
    while let Some(Ok(_)) = peer.socket.next().await {}
    soon("the end", async {
        while bridge.is_running().await {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    let again = tokio::time::timeout(Duration::from_millis(100), hub.accept_silently()).await;
    assert!(again.is_err(), "it came back");
}

/// Nothing of what was said last is lost, and the screen is the last word.
#[tokio::test]
async fn a_bridge_that_finishes_sends_what_is_queued() {
    let hub = FakeHub::new().await;
    let (worker, session) = FakeWorker::with(FakeSession::showing(json!({"screen": "LAST"})));
    let mut config = BridgeConfig::new(worker, "w1", hub.url.as_str());
    // Its own snapshots would come too late.
    config.snapshot_debounce = Duration::from_secs(3600);
    let bridge = TermBridge::new(config).unwrap();
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    for n in 0..50 {
        session.fire(json!({}), format!("{n};").as_bytes());
    }
    let reading = async {
        let mut said = String::new();
        while !said.ends_with("49;") {
            said.push_str(&peer.next_data().await);
        }
        assert_eq!(said.matches(';').count(), 50, "{said}");
        assert_eq!(peer.next_control("snapshot").await["screen"], "LAST");
        while let Some(Ok(_)) = peer.socket.next().await {}
    };
    let within = Duration::from_secs(10);
    soon("the end", async {
        tokio::join!(bridge.finish(within), reading);
    })
    .await;
    assert!(!bridge.is_running().await);
    // Without a hub there is nobody to tell, and with a silent one it gives up.
    bridge.finish(within).await;
    bridge.start().await.unwrap();
    let _silent = hub.accept_silently().await;
    soon("giving up", bridge.finish(within)).await;
}
