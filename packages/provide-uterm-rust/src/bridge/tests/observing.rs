// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an observer is told, and that its failures end the connection before
//! the bridge acts.

use std::sync::{Arc, Mutex};

use futures_util::SinkExt as _;
use serde_json::{json, Map, Value};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use super::hub::{until, FakeHub, FakeSession, FakeWorker};
use crate::bridge::observer::Unobserved;
use crate::bridge::{lock, BoxError, LinkError, Observer};

/// Logs every call as one line. `fail_on` names a method that fails.
#[derive(Default)]
struct Recorder {
    fail_on: &'static str,
    calls: Mutex<Vec<String>>,
    screens: Mutex<Vec<Option<Map<String, Value>>>>,
}

impl Recorder {
    fn note(&self, method: &str, line: String) -> Result<(), BoxError> {
        lock(&self.calls).push(line);
        if self.fail_on == method {
            return Err("recording store down".into());
        }
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    async fn saw(&self, line: &str) {
        until(line, || self.calls().iter().any(|call| call == line)).await;
    }
}

impl Observer for Recorder {
    fn attempt_started(&self) {
        let _ = self.note("", "attempt".into());
    }

    fn connected(&self) -> Result<(), BoxError> {
        self.note("connected", "connected".into())
    }

    fn frame_sent(&self, payload: &str, frame: &Map<String, Value>) -> Result<(), BoxError> {
        let data = frame
            .get("data")
            .map(|data| format!(" {data} as {payload:?}"));
        let line = format!("sent {}{}", frame["type"], data.unwrap_or_default());
        self.note("frame_sent", line)
    }

    fn wire_received(&self, text: &str) -> Result<(), BoxError> {
        self.note("wire_received", format!("wire {text:?}"))
    }

    fn control_received(&self, message: &Map<String, Value>) -> Result<(), BoxError> {
        self.note("control_received", format!("control {}", message["type"]))
    }

    fn input_received(&self, data: &str) -> Result<(), BoxError> {
        self.note("input_received", format!("input {data:?}"))
    }

    fn record_settled_screen(
        &self,
        screen: &dyn Fn() -> Option<Map<String, Value>>,
    ) -> Result<(), BoxError> {
        if self.fail_on == "record_settled_screen" {
            return Err("recording store down".into());
        }
        lock(&self.screens).push(screen());
        Ok(())
    }

    fn attempt_ended(&self, error: Option<&LinkError>) {
        let error = error.map(|e| format!(" {e}"));
        let _ = self.note("", format!("ended{}", error.unwrap_or_default()));
    }
}

fn recorder(fail_on: &'static str) -> Arc<Recorder> {
    Arc::new(Recorder {
        fail_on,
        ..Recorder::default()
    })
}

#[tokio::test]
async fn one_connections_traffic_is_reported_in_order() {
    let hub = FakeHub::new().await;
    let (worker, session) = FakeWorker::with(FakeSession::showing(json!({"screen": "S"})));
    let observer = recorder("");
    let bridge = hub.bridge_with(worker, |c| c.observer = Some(observer.clone()));
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    observer.saw("sent \"worker_hello\"").await;
    peer.socket
        .send(Message::binary(b"k\xe9".to_vec()))
        .await
        .unwrap();
    observer.saw("input \"k\u{e9}\"").await;
    peer.control(json!({"type": "snapshot_req"})).await;
    observer.saw("sent \"snapshot\"").await;
    session.fire(json!({}), b"out");
    observer.saw("sent \"term\" \"out\" as \"out\"").await;
    bridge.stop().await;
    let calls = observer.calls();
    assert_eq!(
        calls[..4],
        [
            "attempt",
            "connected",
            "sent \"worker_hello\"",
            "wire \"k\u{e9}\""
        ]
    );
    assert!(calls.contains(&"control \"snapshot_req\"".to_owned()));
    // Stopping is not a failure.
    assert_eq!(calls.last().unwrap(), "ended");
    assert_eq!(session.keys(), ["k\u{e9}"]);
}

#[tokio::test]
async fn an_attempt_reports_why_it_ended() {
    let hub = FakeHub::new().await;
    let observer = recorder("");
    let bridge = hub.bridge_with(Arc::default(), |c| c.observer = Some(observer.clone()));
    bridge.start().await.unwrap();
    let reason = CloseFrame {
        code: 1000.into(),
        reason: "bye".into(),
    };
    hub.accept().await.socket.close(Some(reason)).await.unwrap();
    observer
        .saw("ended connection closed (code Some(1000), reason \"bye\")")
        .await;
    let mut peer = hub.accept().await;
    peer.text("\u{10}\u{3}").await;
    observer
        .saw("ended invalid control channel: invalid control prefix")
        .await;
    drop(peer);
    hub.refuse(404).await;
    observer
        .saw("ended WebSocket handshake refused (status 404)")
        .await;
    bridge.stop().await;
}

#[tokio::test]
async fn a_dial_abandoned_by_a_stop_is_not_a_failure() {
    let hub = FakeHub::new().await;
    let observer = recorder("");
    let bridge = hub.bridge_with(Arc::default(), |c| c.observer = Some(observer.clone()));
    bridge.start().await.unwrap();
    let _held = hub.accept_silently().await;
    bridge.stop().await;
    assert_eq!(observer.calls(), ["attempt", "ended"]);
}

#[tokio::test]
async fn a_failing_observer_ends_the_connection_before_the_bridge_acts() {
    for method in [
        "connected",
        "frame_sent",
        "record_settled_screen",
        "wire_received",
        "input_received",
        "control_received",
    ] {
        let hub = FakeHub::new().await;
        let (worker, session) = FakeWorker::with(FakeSession::default());
        let observer = recorder(method);
        let bridge = hub.bridge_with(worker.clone(), |c| {
            c.observer = Some(observer.clone());
            c.record_screens = true;
        });
        bridge.start().await.unwrap();
        let mut peer = hub.accept().await;
        // The connection may be over already, which is the point.
        let step = json!({"type": "control", "action": "step"});
        let step = crate::controlchannel::encode_control_frame(&super::hub::object(step));
        let message = if method == "control_received" {
            step
        } else {
            "ls\r".to_owned()
        };
        let _ = peer.socket.send(Message::text(message)).await;
        observer.saw("ended recording store down").await;
        if method.ends_with("_received") {
            assert_eq!(session.keys(), Vec::<String>::new(), "{method}");
            assert_eq!(*lock(&worker.steps), 0, "{method}");
        }
        bridge.stop().await;
    }
}

/// The greeting is recorded like the rest: what cannot be recorded ends the
/// connection before anything else is said over it.
#[tokio::test]
async fn an_unrecorded_greeting_ends_the_connection() {
    let hub = FakeHub::new().await;
    let (worker, session) = FakeWorker::with(FakeSession::showing(json!({"screen": "S"})));
    let observer = recorder("frame_sent");
    let bridge = hub.bridge_with(worker, |c| c.observer = Some(observer.clone()));
    bridge.start().await.unwrap();
    let _peer = hub.accept().await;
    observer.saw("ended recording store down").await;
    bridge.stop().await;
    session.fire(json!({}), b"out");
    let calls = observer.calls();
    let sent = |line: &&String| line.starts_with("sent ");
    assert!(calls
        .iter()
        .filter(sent)
        .all(|line| line == "sent \"worker_hello\""));
}

/// A hub that goes away without a word is a failure, unlike stopping.
#[tokio::test]
async fn a_hub_that_vanishes_is_reported() {
    let hub = FakeHub::new().await;
    let (worker, _session) = FakeWorker::with(FakeSession::showing(json!({"screen": "S"})));
    let observer = recorder("");
    let bridge = hub.bridge_with(worker, |c| c.observer = Some(observer.clone()));
    bridge.start().await.unwrap();
    let mut peer = hub.accept().await;
    peer.next_control("worker_hello").await;
    drop(peer);
    let failed = |call: &String| call.starts_with("ended ");
    until("a failure", || observer.calls().iter().any(failed)).await;
    // And the bridge comes back.
    hub.accept().await.next_control("worker_hello").await;
    bridge.stop().await;
}

#[tokio::test]
async fn a_recorded_session_is_offered_its_screen_without_sending_it() {
    for record in [true, false] {
        let hub = FakeHub::new().await;
        let (worker, _session) = FakeWorker::with(FakeSession::showing(json!({"screen": "S"})));
        let observer = recorder("");
        let bridge = hub.bridge_with(worker, |c| {
            c.observer = Some(observer.clone());
            c.record_screens = record;
        });
        bridge.start().await.unwrap();
        let mut peer = hub.accept().await;
        peer.next_control("worker_hello").await;
        if record {
            until("three screens", || lock(&observer.screens).len() >= 3).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        bridge.stop().await;
        let screens = lock(&observer.screens).clone();
        assert_eq!(screens.is_empty(), !record);
        assert!(screens.iter().all(|s| s.as_ref().unwrap()["screen"] == "S"));
        assert!(!observer.calls().contains(&"sent \"snapshot\"".to_owned()));
    }
}

#[test]
fn the_default_observer_ignores_everything() {
    let nothing = Map::new();
    Unobserved.attempt_started();
    Unobserved.attempt_ended(None);
    for result in [
        Unobserved.connected(),
        Unobserved.frame_sent("", &nothing),
        Unobserved.wire_received(""),
        Unobserved.control_received(&nothing),
        Unobserved.input_received(""),
        Unobserved.record_settled_screen(&|| panic!("built a screen")),
    ] {
        result.unwrap();
    }
}
