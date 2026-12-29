// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The worker's pause gate against the `CPython` corpus recorded by
//! `gen_hijackable_golden.py`, and its watchdog on a paused clock.

#![cfg(test)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use proptest::prelude::*;
use provide_uterm::bridge::{BridgeError, Hijackable, WatchdogOptions, DEFAULT_STEP_CHECKPOINTS};
use serde_json::{json, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/hijackable_golden.json"
);

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn hijacked() -> Hijackable {
    let worker = Hijackable::new();
    worker.set_hijacked(true);
    worker
}

/// Whether a checkpoint lets the loop through at once.
fn passes(worker: &Hijackable) -> bool {
    worker.await_if_hijacked().now_or_never().is_some()
}

#[test]
fn steps_match_the_reference() {
    let corpus = golden();
    assert_eq!(corpus["default_checkpoints"], DEFAULT_STEP_CHECKPOINTS);
    let cases = corpus["steps"].as_array().unwrap();
    assert_eq!(cases.len(), 13);
    for case in cases {
        let worker = Hijackable::new();
        worker.set_hijacked(case["hijacked"].as_bool().unwrap());
        let requests = case["requests"].as_array().unwrap();
        if requests.is_empty() {
            worker.request_step(DEFAULT_STEP_CHECKPOINTS);
        }
        for request in requests {
            worker.request_step(request.as_i64().unwrap());
        }
        assert_eq!(worker.step_tokens(), case["tokens"], "{}", case["name"]);
    }
}

#[test]
fn the_gate_matches_the_reference() {
    let want = golden()["gate"].clone();
    assert!(passes(&Hijackable::new()));
    let worker = hijacked();
    worker.request_step(2);
    assert!(passes(&worker));
    assert_eq!(worker.step_tokens(), want["after_one_step"]);
    assert!(passes(&worker));
    assert_eq!(worker.step_tokens(), want["after_two_steps"]);
    assert_eq!(json!(!passes(&worker)), want["blocks_without_tokens"]);
    worker.request_step(4);
    worker.set_hijacked(false);
    assert_eq!(worker.step_tokens(), want["tokens_after_resume"]);
    worker.set_hijacked(true);
    assert_eq!(worker.step_tokens(), want["tokens_after_rehijack"]);
}

#[test]
fn a_waiting_checkpoint_resumes_even_if_paused_again() {
    let worker = hijacked();
    let mut waiting = Box::pin(worker.await_if_hijacked());
    assert!(waiting.as_mut().now_or_never().is_none());
    // A step counts from the next checkpoint, not this one.
    worker.request_step(1);
    assert!(waiting.as_mut().now_or_never().is_none());
    worker.set_hijacked(false);
    worker.set_hijacked(true);
    assert!(waiting.now_or_never().is_some());
    assert!(worker.is_hijacked());
}

/// A counting callback, and the options that call it every `stuck` seconds.
fn counting(stuck: u64) -> (Arc<AtomicUsize>, WatchdogOptions) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let options = WatchdogOptions {
        stuck_timeout: Duration::from_secs(stuck),
        check_interval: Duration::from_secs(1),
        on_stuck: Some(Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        })),
    };
    (count, options)
}

async fn pass(seconds: f64) {
    tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
}

#[tokio::test(start_paused = true)]
async fn the_watchdog_fires_once_per_timeout_without_progress() {
    let worker = Hijackable::new();
    let (count, options) = counting(3);
    worker.start_watchdog(options.clone()).unwrap();
    // A second start changes nothing.
    worker.start_watchdog(options).unwrap();
    pass(2.5).await;
    worker.note_progress();
    pass(2.0).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    pass(2.0).await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    pass(3.0).await;
    assert_eq!(count.load(Ordering::SeqCst), 2);
    worker.stop_watchdog().await;
    worker.stop_watchdog().await;
    pass(100.0).await;
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn time_spent_hijacked_is_not_time_spent_stuck() {
    let worker = hijacked();
    let (count, options) = counting(3);
    worker.start_watchdog(options).unwrap();
    pass(10.5).await;
    worker.set_hijacked(false);
    pass(2.0).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    pass(2.0).await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_callback_does_not_end_the_watchdog() {
    let worker = Hijackable::new();
    let (count, mut options) = counting(1);
    let call = options.on_stuck.take().unwrap();
    options.on_stuck = Some(Arc::new(move || {
        drop(call());
        panic!("callback")
    }));
    // Checked no more often than every half second, however small.
    options.check_interval = Duration::ZERO;
    worker.start_watchdog(options).unwrap();
    pass(5.0).await;
    assert!(count.load(Ordering::SeqCst) >= 3);
    worker.cleanup_hijack().await;
}

#[tokio::test(start_paused = true)]
async fn dropping_the_worker_stops_its_watchdog() {
    let worker = hijacked();
    let (count, options) = counting(1);
    assert_ne!(
        format!("{worker:?}{options:?}{:?}", WatchdogOptions::default()).len(),
        0
    );
    worker.start_watchdog(options).unwrap();
    worker.cleanup_hijack().await;
    assert!(!worker.is_hijacked());
    let (dropped, options) = counting(1);
    worker.start_watchdog(options).unwrap();
    drop(worker);
    pass(100.0).await;
    let fired = (count.load(Ordering::SeqCst), dropped.load(Ordering::SeqCst));
    assert_eq!(fired, (0, 0));
}

#[test]
fn a_watchdog_needs_a_runtime() {
    let started = Hijackable::default().start_watchdog(WatchdogOptions::default());
    assert_eq!(started, Err(BridgeError::NoRuntime));
}

proptest! {
    #[test]
    fn tokens_stay_in_range(requests in prop::collection::vec(any::<i64>(), 0..10)) {
        let worker = hijacked();
        for request in requests {
            worker.request_step(request);
            prop_assert!((0..=100).contains(&worker.step_tokens()));
        }
    }
}
