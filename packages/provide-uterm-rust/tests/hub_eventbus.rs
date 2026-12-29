// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `eventbus_test.go`, the Python byte budget and delivery properties.

// Test helpers assert by panicking, like the tests that call them.
#![allow(clippy::unwrap_used, clippy::panic, clippy::needless_pass_by_value)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::hub::{Delivery, Event, EventBus, EventBusError, EventBusOptions, Subscription};
use serde_json::{json, Value};

fn obj(value: Value) -> Event {
    value.as_object().cloned().unwrap_or_default()
}

fn evt(seq: i64, kind: &str, data: Value) -> Event {
    obj(json!({"seq": seq, "ts": 1.0, "type": kind, "data": data}))
}

fn recv(sub: &Subscription) -> Event {
    match sub.try_recv() {
        Some(Delivery::Event(event)) => event,
        other => panic!("expected an event, got {other:?}"),
    }
}

fn seq(sub: &Subscription) -> i64 {
    recv(sub)["seq"].as_i64().unwrap()
}

fn watch(bus: &EventBus, worker: &str) -> Subscription {
    bus.watch(worker, None, None).unwrap()
}

fn with(options: EventBusOptions) -> EventBus {
    EventBus::new(options)
}

fn depth(max_queue_depth: usize) -> EventBus {
    with(EventBusOptions {
        max_queue_depth,
        ..Default::default()
    })
}

#[test]
fn delivery_adds_worker_id() {
    let bus = EventBus::default();
    let sub = watch(&bus, "w1");
    let e = evt(1, "snapshot", json!({"screen": "hello"}));
    bus.enqueue("w1", &e);
    let mut want = e.clone();
    want.insert("worker_id".into(), "w1".into());
    assert_eq!(recv(&sub), want);
    bus.enqueue("no-such", &e);
    assert!(sub.is_empty());
    assert_eq!(sub.worker_id(), "w1");
    assert_ne!(sub.id(), watch(&bus, "w1").id());
}

#[test]
fn multiple_subscribers_and_worker_isolation() {
    let bus = EventBus::default();
    let (a, b, c) = (watch(&bus, "w1"), watch(&bus, "w1"), watch(&bus, "w2"));
    bus.enqueue("w1", &evt(1, "snapshot", json!({})));
    bus.enqueue("w2", &evt(2, "snapshot", json!({})));
    assert_eq!((seq(&a), seq(&b), seq(&c)), (1, 1, 2));
}

#[test]
fn event_type_filter() {
    let bus = EventBus::default();
    let sub = bus.watch("w1", Some(&["snapshot"]), None).unwrap();
    bus.enqueue("w1", &evt(2, "input_send", json!({})));
    bus.enqueue("w1", &obj(json!({"seq": 3})));
    bus.enqueue("w1", &evt(1, "snapshot", json!({})));
    assert_eq!(seq(&sub), 1);
    assert!(sub.is_empty());
}

#[test]
fn pattern_filter() {
    let bus = EventBus::default();
    let sub = bus.watch("w1", None, Some(r"\$")).unwrap();
    bus.enqueue("w1", &evt(1, "snapshot", json!({"screen": "$ ls"})));
    bus.enqueue("w1", &evt(2, "snapshot", json!({"screen": "hello"})));
    bus.enqueue("w1", &evt(3, "snapshot", json!({})));
    bus.enqueue("w1", &obj(json!({"seq": 4, "type": "snapshot"})));
    bus.enqueue("w1", &obj(json!({"seq": 5, "data": "$"})));
    assert_eq!(seq(&sub), 1);
    assert!(sub.is_empty());
}

#[test]
fn non_string_screens_are_stringified_as_python_does() {
    let bus = EventBus::default();
    for (screen, pattern) in [
        (json!(123), "123"),
        (json!(null), "^None$"),
        (json!(true), "^True$"),
        (json!(1.0), r"^1\.0$"),
        (json!([false, "a"]), r"^\[False, 'a'\]$"),
        (json!({"k": 1}), r"^\{'k': 1\}$"),
    ] {
        let sub = bus.watch("w1", None, Some(pattern)).unwrap();
        bus.enqueue("w1", &evt(1, "snapshot", json!({"screen": screen})));
        assert_eq!(sub.len(), 1, "{pattern}");
    }
}

#[test]
fn match_input_is_bounded_in_characters() {
    let bus = with(EventBusOptions {
        max_match_input_chars: 8,
        ..Default::default()
    });
    let sub = bus.watch("w1", None, Some("Z")).unwrap();
    bus.enqueue("w1", &evt(1, "snapshot", json!({"screen": "abcdefghZ"})));
    assert!(sub.is_empty());
    bus.enqueue("w1", &evt(2, "snapshot", json!({"screen": "éééééééZ"})));
    assert_eq!(seq(&sub), 2);
}

#[test]
fn overflow_drops_oldest_and_counts() {
    let metrics = Arc::new(AtomicUsize::new(0));
    let seen = metrics.clone();
    let bus = with(EventBusOptions {
        max_queue_depth: 2,
        on_metric: Some(Arc::new(move |name, by| {
            assert_eq!((name, by), ("event_bus_subscriber_drop_total", 1));
            seen.fetch_add(1, Ordering::SeqCst);
        })),
        ..Default::default()
    });
    let sub = watch(&bus, "w1");
    for i in 0..4 {
        bus.enqueue("w1", &evt(i, "x", json!({})));
    }
    assert_eq!((sub.len(), sub.dropped()), (2, 2));
    bus.close_worker("w1");
    assert_eq!((sub.dropped(), metrics.load(Ordering::SeqCst)), (3, 3));
    assert_eq!(seq(&sub), 3);
    assert_eq!(sub.try_recv(), Some(Delivery::Closed));
}

#[test]
fn panicking_metric_sink_never_reaches_the_caller() {
    let bus = with(EventBusOptions {
        max_queue_depth: 1,
        on_metric: Some(Arc::new(|_, _| std::panic::resume_unwind(Box::new("sink")))),
        ..Default::default()
    });
    let sub = watch(&bus, "w1");
    bus.enqueue("w1", &evt(1, "x", json!({})));
    bus.enqueue("w1", &evt(2, "x", json!({})));
    assert_eq!((seq(&sub), sub.dropped()), (2, 1));
}

#[test]
fn close_worker_and_removal() {
    let bus = EventBus::default();
    let sub = watch(&bus, "w1");
    bus.close_worker("no-such");
    bus.close_worker("w1");
    assert_eq!(sub.try_recv(), Some(Delivery::Closed));
    assert_eq!(bus.subscriber_count("w1"), 0);
    sub.remove();
    sub.remove();

    let (a, b) = (watch(&bus, "w1"), watch(&bus, "w1"));
    assert_eq!(bus.subscriber_count("w1"), 2);
    b.remove();
    assert_eq!(bus.subscriber_count("w1"), 1);
    bus.enqueue("w1", &evt(1, "x", json!({})));
    assert_eq!(seq(&a), 1);
    assert!(b.is_empty());
    drop(a);
    assert_eq!(bus.subscriber_count("w1"), 0);
}

#[test]
fn closed_bus() {
    let bus = EventBus::default();
    let old = watch(&bus, "w1");
    bus.close();
    bus.close();
    let new = watch(&bus, "w1");
    bus.enqueue("w1", &evt(1, "x", json!({})));
    for sub in [&old, &new] {
        assert_eq!(sub.try_recv(), Some(Delivery::Closed));
        assert_eq!(sub.try_recv(), None);
    }
    assert_eq!(bus.subscriber_count("w1"), 0);
}

#[test]
fn watch_refusals() {
    let bus = with(EventBusOptions {
        max_subscribers_per_worker: 1,
        max_pattern_length: 8,
        ..Default::default()
    });
    assert!(matches!(
        bus.watch("w2", None, Some("aaaaaaaaa")),
        Err(EventBusError::Pattern(_))
    ));
    let _held = watch(&bus, "w1");
    let err = bus.watch("w1", None, None).unwrap_err();
    assert_eq!(
        err.to_string(),
        "EventBus: max subscribers (1) reached for worker 'w1'"
    );
}

#[test]
fn pending_override() {
    let bus = with(EventBusOptions {
        pending_override: Some(Arc::new(|w| (w == "w1").then_some(7))),
        ..Default::default()
    });
    assert_eq!(watch(&bus, "w1").pending(), 7);
    assert_eq!(watch(&bus, "w2").pending(), 0);
}

fn bytes(max_queue_bytes: usize) -> EventBus {
    with(EventBusOptions {
        max_queue_bytes,
        ..Default::default()
    })
}

#[test]
fn byte_budget_drops_oldest_and_trims_terminal_text() {
    let bus = bytes(200);
    let sub = watch(&bus, "w1");
    for i in 0..10 {
        bus.enqueue("w1", &evt(i, "x", json!({"pad": "p".repeat(40)})));
        assert!(sub.queued_bytes() <= 200);
    }
    assert_eq!(sub.len() as u64 + sub.dropped(), 10);

    for (kind, field) in [
        ("term", "data"),
        ("snapshot", "screen"),
        ("log", "formatted"),
    ] {
        let bus = bytes(200);
        let sub = watch(&bus, "w1");
        let text = format!("{}END", "é".repeat(500));
        bus.enqueue("w1", &evt(1, kind, json!({field: text, "raw_tail": "r"})));
        assert!(sub.queued_bytes() <= 200);
        let got = recv(&sub);
        assert!(got["data"][field].as_str().unwrap().ends_with("éEND"));
        assert_eq!(got["data"]["raw_tail"] == "", kind == "snapshot");
        assert_eq!((sub.queued_bytes(), sub.dropped()), (0, 0));
    }
}

#[test]
fn unfittable_events_are_dropped() {
    let bus = bytes(40);
    let sub = watch(&bus, "w1");
    let long = "p".repeat(100);
    bus.enqueue("w1", &obj(json!({"data": "not a map", "pad": long})));
    bus.enqueue("w1", &evt(1, "term", json!({"data": 1, "pad": long})));
    bus.enqueue("w1", &evt(1, "term", json!({"data": "x", "pad": long})));
    assert_eq!((sub.len(), sub.dropped()), (0, 3));
}

#[tokio::test]
async fn recv_wakes_on_delivery_and_close() {
    let bus = EventBus::default();
    let sub = watch(&bus, "w1");
    let producer = bus.clone();
    let task = tokio::spawn(async move {
        producer.enqueue("w1", &evt(1, "x", json!({})));
        producer.close_worker("w1");
    });
    assert!(matches!(sub.recv().await, Delivery::Event(e) if e["seq"] == 1));
    assert_eq!(sub.recv().await, Delivery::Closed);
    task.await.unwrap();
    let after = tokio::time::timeout(Duration::from_millis(1), sub.recv()).await;
    assert!(after.is_err());
}

#[test]
fn concurrent_producers_lose_no_counts() {
    let bus = depth(3);
    let sub = watch(&bus, "w1");
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for i in 0..200 {
                    bus.enqueue("w1", &evt(i, "x", json!({})));
                }
            });
        }
    });
    assert_eq!(sub.len() as u64 + sub.dropped(), 800);
}

proptest! {
    /// The queue holds exactly the newest `depth` events, in order.
    #[test]
    fn keeps_the_newest_in_order(cap in 1usize..20, n in 0i64..60) {
        let bus = depth(cap);
        let sub = watch(&bus, "w1");
        for i in 0..n {
            bus.enqueue("w1", &evt(i, "x", json!({})));
        }
        let got: Vec<i64> = std::iter::from_fn(|| (!sub.is_empty()).then(|| seq(&sub))).collect();
        let kept = n.min(i64::try_from(cap).unwrap());
        prop_assert_eq!(got, (n - kept..n).collect::<Vec<_>>());
        prop_assert_eq!(sub.dropped(), u64::try_from(n - kept).unwrap());
    }

    #[test]
    fn byte_budget_holds_for_any_text(cap in 1usize..400, texts in prop::collection::vec(".{0,200}", 0..12)) {
        let bus = bytes(cap);
        let sub = watch(&bus, "w1");
        for text in &texts {
            bus.enqueue("w1", &evt(1, "term", json!({"data": text})));
            prop_assert!(sub.queued_bytes() <= cap);
        }
    }

    #[test]
    fn any_pattern_is_total(pattern in ".{0,60}", screen in ".{0,60}") {
        let bus = EventBus::default();
        if let Ok(sub) = bus.watch("w1", None, Some(&pattern)) {
            bus.enqueue("w1", &evt(1, "snapshot", json!({"screen": screen})));
            prop_assert!(sub.len() <= 1);
        }
    }
}
