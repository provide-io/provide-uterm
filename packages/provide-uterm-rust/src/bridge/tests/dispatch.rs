// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the bridge does with its worker, without a socket.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::hub::{object, FakeSession, FakeWorker, Object};
use crate::bridge::worker_link::Outbound;
use crate::bridge::{
    lock, BridgeConfig, BridgeError, InputMode, Observer, TermBridge, TermEncoding, Worker,
};

struct Watching;
impl Observer for Watching {}

fn config(worker: &Arc<FakeWorker>) -> BridgeConfig {
    BridgeConfig::new(worker.clone(), "w", "http://hub.test")
}

fn bridge(worker: &Arc<FakeWorker>) -> TermBridge {
    TermBridge::new(config(worker)).unwrap()
}

/// Everything queued so far.
fn queued(bridge: &TermBridge) -> Vec<Outbound> {
    let mut queues = bridge.inner.queues.try_lock().unwrap();
    std::iter::from_fn(|| queues.frames.try_recv().ok()).collect()
}

fn queued_control(bridge: &TermBridge) -> Object {
    match queued(bridge).as_slice() {
        [Outbound::Control(frame)] => frame.clone(),
        other => panic!("expected one control frame, got {other:?}"),
    }
}

fn changed(bridge: &TermBridge) -> bool {
    let mut queues = bridge.inner.queues.try_lock().unwrap();
    let changed = queues.changes.has_changed().unwrap();
    queues.changes.mark_unchanged();
    changed
}

async fn dispatch(bridge: &TermBridge, message: Value) {
    bridge.inner.dispatch(object(message)).await;
}

#[test]
fn a_session_is_watched_once_and_its_output_is_queued() {
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let bridge = bridge(&worker);
    bridge.attach_session();
    bridge.attach_session();
    assert_eq!(lock(&session.watches).len(), 1);
    session.fire(json!({"screen": "s"}), b"Hello");
    assert_eq!(queued(&bridge), [Outbound::Term("Hello".into())]);
    assert!(changed(&bridge));
    // A new screen without output is remembered, not sent.
    session.fire(json!({"screen": "s2"}), b"");
    assert_eq!(queued(&bridge), []);
    assert!(!changed(&bridge));
    assert_eq!(bridge.inner.snapshot().unwrap()["screen"], "s2");
}

#[test]
fn a_dropped_bridge_is_not_kept_alive_by_its_session() {
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let bridge = bridge(&worker);
    bridge.attach_session();
    let inner = Arc::downgrade(&bridge.inner);
    drop(bridge);
    assert!(inner.upgrade().is_none());
    session.fire(json!({}), b"late");
}

#[test]
fn a_resize_note_is_due_a_snapshot_but_is_not_a_screen() {
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let bridge = bridge(&worker);
    bridge.attach_session();
    session.fire(json!({"resized": true, "cols": 100, "rows": 40}), b"");
    assert!(changed(&bridge));
    assert_eq!(bridge.inner.snapshot().unwrap()["cols"], 80);
}

#[test]
fn a_mode_chosen_in_the_session_is_announced() {
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let bridge = bridge(&worker);
    bridge.attach_session();
    let hello = |bridge: &TermBridge| bridge.inner.greeting().remove(0).into_frame();
    let mut wanted = hello(&bridge);
    assert_eq!(wanted["input_mode"], "open");
    wanted.insert("input_mode".into(), "hijack".into());
    session.fire(json!({"input_mode": "hijack"}), b"");
    let mut told = queued_control(&bridge);
    for frame in [&mut told, &mut wanted] {
        assert!(frame.remove("ts").is_some());
    }
    assert_eq!(told, wanted);
    // It is no screen, and what every connection opens with stays.
    assert!(!changed(&bridge));
    assert_eq!(bridge.inner.snapshot().unwrap()["cols"], 80);
    assert_eq!(hello(&bridge)["input_mode"], "open");
}

#[test]
fn output_past_a_full_queue_is_dropped() {
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let bridge = bridge(&worker);
    bridge.attach_session();
    while bridge.inner.offer(Outbound::Term("x".into())) {}
    session.fire(json!({}), b"dropped");
    let frames = queued(&bridge);
    assert_eq!(frames.len(), 2000);
    assert!(!frames.contains(&Outbound::Term("dropped".into())));
}

#[test]
fn long_output_is_split_below_the_hubs_event_cap() {
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let mut config = config(&worker);
    config.max_event_data_chars = 256;
    let bridge = TermBridge::new(config).unwrap();
    bridge.attach_session();
    // Box-drawing: three bytes of UTF-8 per character.
    session.fire(json!({}), &[0xcd; 600]);
    let sizes: Vec<usize> = queued(&bridge)
        .into_iter()
        .map(|frame| match frame {
            Outbound::Term(text) => text.chars().count(),
            other @ Outbound::Control(_) => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(sizes, [256, 256, 88]);
}

#[test]
fn output_is_decoded_as_configured() {
    for (encoding, want) in [(TermEncoding::Cp437, "╔═╗"), (TermEncoding::Latin1, "ÉÍ»")] {
        let (worker, session) = FakeWorker::with(FakeSession::default());
        let mut config = config(&worker);
        config.encoding = encoding;
        let bridge = TermBridge::new(config).unwrap();
        bridge.attach_session();
        session.fire(json!({}), &[0xc9, 0xcd, 0xbb]);
        assert_eq!(queued(&bridge), [Outbound::Term(want.into())]);
    }
}

#[test]
fn a_snapshot_is_live_then_cached_then_empty() {
    assert!(bridge(&Arc::default()).inner.snapshot().is_none());
    let (worker, _) = FakeWorker::with(FakeSession::showing(json!({"screen": "live"})));
    assert_eq!(bridge(&worker).inner.snapshot().unwrap()["screen"], "live");
    let (worker, session) = FakeWorker::with(FakeSession::default());
    let bridge = bridge(&worker);
    assert_eq!(bridge.inner.snapshot().unwrap()["screen"], "");
    session.fire(json!({"screen": "cached"}), b"x");
    assert_eq!(bridge.inner.snapshot().unwrap()["screen"], "cached");
}

/// Every case of the Go `TestDispatchControl`.
#[tokio::test]
async fn hub_messages_reach_the_worker() {
    let (worker, session) = FakeWorker::with(FakeSession::showing(json!({"screen": "scr"})));
    let bridge = bridge(&worker);
    for action in ["pause", "resume", "step", "wat"] {
        dispatch(&bridge, json!({"type": "control", "action": action})).await;
    }
    assert_eq!(worker.hijacks(), [true, false]);
    assert_eq!(*lock(&worker.steps), 1);
    let reported: Vec<Value> = queued(&bridge)
        .into_iter()
        .map(|frame| frame.into_frame()["hijacked"].clone())
        .collect();
    assert_eq!(reported, [json!(true), json!(false)]);

    for (cols, rows) in [
        (json!(132), json!(50)),
        (json!(0), json!(null)),
        (json!(1e300), json!("nope")),
    ] {
        dispatch(
            &bridge,
            json!({"type": "resize", "cols": cols, "rows": rows}),
        )
        .await;
    }
    dispatch(&bridge, json!({"type": "resize"})).await;
    assert_eq!(
        *lock(&session.sizes),
        [(132, 50), (80, 25), (u16::MAX, 25), (80, 25)]
    );

    for ignored in [
        json!({"type": "resume_ok"}),
        json!({"type": "resume_failed", "reason": "nope"}),
        json!({"type": 5}),
        json!({}),
    ] {
        dispatch(&bridge, ignored).await;
    }
    dispatch(&bridge, json!({"type": "snapshot_req"})).await;
    assert_eq!(queued_control(&bridge)["screen"], "scr");
}

#[tokio::test]
async fn a_resume_token_is_kept_only_when_usable() {
    let bridge = bridge(&Arc::default());
    assert_eq!(bridge.resume_token(), None);
    dispatch(&bridge, json!({"type": "session_token", "token": "tok1"})).await;
    for token in [json!(""), json!(null), json!("x".repeat(4097))] {
        dispatch(&bridge, json!({"type": "session_token", "token": token})).await;
    }
    assert_eq!(bridge.resume_token().as_deref(), Some("tok1"));
    let greeting = bridge.inner.greeting();
    let resume = greeting.last().unwrap().clone().into_frame();
    assert_eq!(resume, object(json!({"type": "resume", "token": "tok1"})));
}

#[tokio::test]
async fn other_messages_go_to_their_handler() {
    let bridge = bridge(&Arc::default());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    bridge.register_message_handler("custom", Arc::new(|_| panic!("replaced below")));
    bridge.register_message_handler(
        "custom",
        Arc::new(move |message| {
            let sent = tx.send(message).map_err(Into::into);
            Box::pin(async { sent })
        }),
    );
    bridge.register_message_handler(
        "boom",
        Arc::new(|_| Box::pin(async { Err("kaboom".into()) })),
    );
    // The bridge's own types cannot be taken over.
    bridge.register_message_handler("resize", Arc::new(|_| panic!("built in")));
    for kind in ["custom", "boom", "resize", "unknown"] {
        dispatch(&bridge, json!({"type": kind, "x": 1})).await;
    }
    assert_eq!(
        rx.try_recv().unwrap(),
        object(json!({"type": "custom", "x": 1}))
    );
}

#[tokio::test]
async fn a_failing_or_absent_worker_is_tolerated() {
    let session = Arc::new(FakeSession {
        fails: true,
        ..FakeSession::default()
    });
    let failing = Arc::new(FakeWorker {
        session: Some(session.clone()),
        fails: true,
        ..FakeWorker::default()
    });
    for worker in [failing, Arc::default()] {
        let bridge = bridge(&worker);
        bridge.attach_session();
        bridge.inner.send_keys("hello\\r").await;
        dispatch(&bridge, json!({"type": "resize", "cols": 1, "rows": 1})).await;
        dispatch(&bridge, json!({"type": "control", "action": "step"})).await;
        // The hub is told even though the worker failed.
        dispatch(&bridge, json!({"type": "control", "action": "pause"})).await;
        assert_eq!(queued_control(&bridge)["hijacked"], true);
    }
    // Keys are forwarded as they are.
    assert_eq!(session.keys(), ["hello\\r"]);
}

#[test]
fn the_hello_advertises_the_configuration() {
    let worker = Arc::<FakeWorker>::default();
    let hello = |config| {
        let bridge = TermBridge::new(config).unwrap();
        bridge
            .inner
            .greeting()
            .first()
            .unwrap()
            .clone()
            .into_frame()
    };
    let mut plain = hello(config(&worker));
    assert!(plain.remove("ts").unwrap().as_f64().unwrap() > 1.0e9);
    let protocol = json!({"min": 1, "max": 1, "preferred": 1});
    let want = json!({"type": "worker_hello", "input_mode": "open", "protocol": protocol});
    assert_eq!(Value::from(plain), want);
    let mut config = config(&worker);
    config.input_mode = InputMode::Hijack;
    config.capabilities = object(json!({"feat": true}));
    let full = hello(config);
    assert_eq!(full["input_mode"], "hijack");
    assert_eq!(full["capabilities"], json!({"feat": true}));
}

#[test]
fn a_configuration_is_validated() {
    type Change = fn(&mut BridgeConfig);
    let worker = Arc::<FakeWorker>::default();
    let cases: [(&str, Change); 21] = [
        ("worker_id", |c| c.worker_id = String::new()),
        ("worker_id", |c| c.worker_id = "..".into()),
        ("worker_id", |c| c.worker_id = "a/b".into()),
        ("worker_id", |c| c.worker_id = "x".repeat(201)),
        ("manager_url", |c| c.manager_url = String::new()),
        ("manager_url", |c| c.manager_url = "ftp://nope".into()),
        ("manager_url", |c| c.manager_url = "http://".into()),
        ("manager_url", |c| c.manager_url = "http://h?x=1".into()),
        ("manager_url", |c| c.manager_url = "http://h#f".into()),
        ("manager_url", |c| {
            c.manager_url = "http://u:s3cret@h".into(); // pragma: allowlist secret
        }),
        ("max_ws_message_bytes", |c| c.max_ws_message_bytes = 1023),
        ("max_ws_message_bytes", |c| {
            c.max_ws_message_bytes = usize::MAX;
        }),
        ("max_event_data_chars", |c| c.max_event_data_chars = 255),
        ("max_event_data_chars", |c| {
            c.max_event_data_chars = usize::MAX;
        }),
        ("dial_timeout", |c| c.dial_timeout = Duration::ZERO),
        ("heartbeat_interval", |c| {
            c.heartbeat_interval = Some(Duration::ZERO);
        }),
        ("heartbeat_interval", |c| {
            c.heartbeat_interval = Some(Duration::MAX);
        }),
        ("record_screens", |c| c.record_screens = true),
        ("bearer_token", |c| {
            c.bearer_token = Some("s3cret\r\n".into());
        }),
        ("resume_token", |c| c.resume_token = Some(String::new())),
        ("resume_token", |c| {
            c.resume_token = Some("s3cret".repeat(1000));
        }),
    ];
    for (setting, change) in cases {
        let mut config = config(&worker);
        change(&mut config);
        let error = TermBridge::new(config).unwrap_err();
        let BridgeError::InvalidConfig { name, .. } = &error else {
            panic!("{error}");
        };
        assert_eq!(*name, setting, "{error}");
        assert!(!format!("{error} {error:?}").contains("s3cret"));
    }
    let mut config = config(&worker);
    config.record_screens = true;
    config.observer = Some(Arc::new(Watching));
    assert!(TermBridge::new(config).is_ok());
}

#[test]
fn debug_output_never_shows_a_token() {
    let mut config = config(&Arc::default());
    config.bearer_token = Some("s3cret".into());
    config.resume_token = Some("s3cret".into());
    config.capabilities = object(json!({"key": "s3cret"}));
    let shown = format!("{config:?} {:?}", TermBridge::new(config.clone()).unwrap());
    assert!(!shown.contains("s3cret"), "{shown}");
}

#[test]
fn starting_needs_a_runtime() {
    let bridge = bridge(&Arc::default());
    let started = futures_util::FutureExt::now_or_never(bridge.start());
    assert_eq!(started, Some(Err(BridgeError::NoRuntime)));
}

#[test]
fn a_worker_without_a_session_has_nothing_to_attach() {
    let worker = Arc::<FakeWorker>::default();
    assert!(worker.session().is_none());
    bridge(&worker).attach_session();
}
