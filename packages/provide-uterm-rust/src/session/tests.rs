// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from the Go `session` package, on tokio's paused clock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;

use super::*;

trait Guard<T> {
    fn guard(&self) -> MutexGuard<'_, T>;
}

impl<T> Guard<T> for Mutex<T> {
    fn guard(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A scriptable session: snapshots are consumed one per call, the last repeats.
struct Fake {
    snapshots: Mutex<Vec<Snapshot>>,
    sent: Mutex<Vec<String>>,
    waits: Mutex<Vec<Duration>>,
    send_fails: bool,
    wait_fails: bool,
    changed: bool,
    connected: bool,
    idle: Option<f64>,
    seq: AtomicU64,
}

impl Fake {
    fn new(snapshots: Vec<Snapshot>) -> Self {
        Self {
            snapshots: Mutex::new(snapshots),
            sent: Mutex::default(),
            waits: Mutex::default(),
            send_fails: false,
            wait_fails: false,
            changed: false,
            connected: true,
            idle: None,
            seq: AtomicU64::new(0),
        }
    }

    fn next(&self) -> Snapshot {
        let mut queue = self.snapshots.guard();
        if queue.len() > 1 {
            queue.remove(0)
        } else {
            queue.first().cloned().unwrap_or_default()
        }
    }

    async fn pause(&self, timeout: Duration) -> Result<(), BoxError> {
        self.waits.guard().push(timeout);
        if self.wait_fails {
            return Err("wait".into());
        }
        tokio::time::sleep(timeout).await;
        Ok(())
    }

    fn record(&self, data: &str) -> Result<(), BoxError> {
        self.sent.guard().push(data.to_owned());
        if self.send_fails {
            return Err("send".into());
        }
        Ok(())
    }

    fn sent(&self) -> Vec<String> {
        self.sent.guard().clone()
    }
}

#[async_trait]
impl Session for Fake {
    async fn wait_for_update(&self, timeout: Duration) -> Result<bool, BoxError> {
        self.pause(timeout).await.map(|()| true)
    }
    fn snapshot(&self) -> Snapshot {
        self.next()
    }
    async fn send(&self, data: &str) -> Result<(), BoxError> {
        self.record(data)
    }
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn seconds_until_idle(&self) -> Option<f64> {
        self.idle
    }
}

#[async_trait]
impl ExpectSession for Fake {
    async fn send(&self, data: &str) -> Result<(), BoxError> {
        self.record(data)
    }
    fn snapshot(&self) -> Snapshot {
        self.next()
    }
    fn screen_change_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }
    async fn wait_for_screen_change(&self, t: Duration, _: u64) -> Result<bool, BoxError> {
        self.pause(t).await.map(|()| self.changed)
    }
}

fn screen(text: &str) -> Snapshot {
    Snapshot {
        screen: text.to_owned(),
        ..Snapshot::default()
    }
}

fn prompt(id: &str, is_idle: bool) -> Snapshot {
    Snapshot {
        screen_hash: "hash".into(),
        captured_at: 123.0,
        prompt_detected: Some(PromptDetection {
            prompt_id: id.into(),
            input_type: "multi_key".into(),
            is_idle,
            kv_data: json!({"credits": "42"}).as_object().cloned(),
        }),
        ..screen(&format!("screen with {id}"))
    }
}

async fn wait(fake: &Fake, options: WaitOptions<'_>) -> Result<PromptResult, SessionError> {
    PromptWaiter::new(fake, None).wait_for_prompt(options).await
}

#[tokio::test(start_paused = true)]
async fn accepts_idle_prompt() {
    let fake = Fake::new(vec![prompt("command_prompt", true)]);
    let got = wait(&fake, WaitOptions::default()).await.unwrap();
    assert_eq!(got.prompt_id, "command_prompt");
    assert!(got.is_idle);
    assert_eq!(got.input_type, "multi_key");
    assert_eq!(got.kv_data.unwrap()["credits"], "42");
}

#[tokio::test(start_paused = true)]
async fn expected_id_and_callback_filters() {
    let fake = Fake::new(vec![
        prompt("other", true),
        prompt("p1", true),
        prompt("command_p2", true),
    ]);
    let (mut reasons, mut seen) = (Vec::new(), 0);
    let got = wait(
        &fake,
        WaitOptions {
            expected_prompt_id: "p".into(),
            on_prompt_seen: Some(Box::new(|_| seen += 1)),
            on_prompt_detected: Some(Box::new(|c| c.detection.prompt_id == "command_p2")),
            on_prompt_rejected: Some(Box::new(|_, r| reasons.push(r.as_str()))),
            ..WaitOptions::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(got.prompt_id, "command_p2");
    assert_eq!(seen, 3);
    assert_eq!(reasons, ["expected_mismatch", "callback_reject"]);

    let fake = Fake::new(vec![prompt("other", true), prompt("command", true)]);
    let mut reasons = Vec::new();
    let options = WaitOptions {
        expected_prompt_id: "command".into(),
        on_prompt_rejected: Some(Box::new(|_, r| reasons.push(r.as_str()))),
        ..WaitOptions::default()
    };
    assert_eq!(wait(&fake, options).await.unwrap().prompt_id, "command");
    assert_eq!(reasons, ["expected_mismatch"]);
}

#[tokio::test(start_paused = true)]
async fn not_idle_waits_then_grace_accepts() {
    let mut fake = Fake::new(vec![prompt("p", false), prompt("p", true)]);
    fake.idle = Some(0.05);
    let mut reasons = Vec::new();
    let options = WaitOptions {
        on_prompt_rejected: Some(Box::new(|_, r| reasons.push(r))),
        ..WaitOptions::default()
    };
    assert!(wait(&fake, options).await.unwrap().is_idle);
    assert_eq!(reasons, [RejectReason::NotIdle]);
    assert_eq!(fake.waits.guard()[0], Duration::from_millis(50));

    // Never idle: accepted once 0.8 of the timeout has passed.
    let fake = Fake::new(vec![prompt("p", false)]);
    let options = WaitOptions {
        timeout: Some(Duration::from_secs(1)),
        read_interval: Some(Duration::from_millis(100)),
        ..WaitOptions::default()
    };
    assert!(!wait(&fake, options).await.unwrap().is_idle);
    assert_eq!(fake.waits.guard().len(), 8);

    let fake = Fake::new(vec![prompt("p", false)]);
    let options = WaitOptions {
        require_idle: false,
        ..WaitOptions::default()
    };
    assert_eq!(wait(&fake, options).await.unwrap().prompt_id, "p");
}

#[tokio::test(start_paused = true)]
async fn times_out_reporting_screens() {
    let fake = Fake::new(vec![screen("no prompt")]);
    let mut screens = Vec::new();
    let options = WaitOptions {
        timeout: Some(Duration::from_millis(100)),
        ..WaitOptions::default()
    };
    let err = PromptWaiter::new(&fake, Some(Box::new(|s: &str| screens.push(s.to_owned()))))
        .wait_for_prompt(options)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "no prompt detected within 100ms");
    assert_eq!(screens, ["no prompt"]);
}

#[tokio::test(start_paused = true)]
async fn waiter_errors() {
    let mut fake = Fake::new(vec![screen("x")]);
    fake.connected = false;
    let got = wait(&fake, WaitOptions::default()).await;
    assert!(matches!(got, Err(SessionError::Disconnected)));

    for snapshot in [screen("x"), prompt("p", false), prompt("p", true)] {
        let mut fake = Fake::new(vec![snapshot]);
        fake.wait_fails = true;
        let options = WaitOptions {
            expected_prompt_id: "zz".into(),
            ..WaitOptions::default()
        };
        assert!(matches!(
            wait(&fake, options).await,
            Err(SessionError::Session(_))
        ));
    }
    let fake = Fake::new(vec![screen("x")]);
    for (timeout, read_interval, ratio) in [
        (Some(MAX_TIMEOUT * 2), None, None),
        (None, Some(Duration::ZERO), None),
        (None, None, Some(f64::NAN)),
        (None, None, Some(-1.0)),
    ] {
        let options = WaitOptions {
            timeout,
            read_interval,
            idle_grace_ratio: ratio,
            ..WaitOptions::default()
        };
        let got = wait(&fake, options).await;
        assert!(matches!(got, Err(SessionError::InvalidParameter(_))));
    }
}

#[tokio::test(start_paused = true)]
async fn input_sender_modes() {
    for (name, keys, want) in [
        ("single_key", "q", "q"),
        ("any_key", "ignored", " "),
        ("multi_key", "look", "look\r"),
        ("", "buy", "buy\r"),
        ("unknown_type", "go", "go\r"),
    ] {
        let fake = Fake::new(vec![]);
        InputSender::new(&fake)
            .send_input(keys, name.into(), None)
            .await
            .unwrap();
        assert_eq!(fake.sent(), [want], "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn input_sender_pause_and_errors() {
    let fake = Fake::new(vec![]);
    let sender = InputSender::new(&fake);
    for (wait_after, want) in [(Some(300), 300), (Some(0), 0), (None, 200)] {
        let start = tokio::time::Instant::now();
        let wait_after = wait_after.map(Duration::from_millis);
        sender
            .send_input("x", InputType::SingleKey, wait_after)
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::from_millis(want));
    }
    let long = "x".repeat(MAX_SEND_BYTES + 1);
    let too_long = sender.send_input(&long, InputType::SingleKey, None).await;
    assert!(matches!(too_long, Err(SessionError::InvalidParameter(_))));
    let too_slow = sender
        .send_input("x", InputType::SingleKey, Some(MAX_TIMEOUT * 2))
        .await;
    assert!(matches!(too_slow, Err(SessionError::InvalidParameter(_))));

    let mut fake = Fake::new(vec![]);
    fake.connected = false;
    let got = InputSender::new(&fake)
        .send_input("x", InputType::default(), None)
        .await;
    assert!(matches!(got, Err(SessionError::Disconnected)));
    fake.connected = true;
    fake.send_fails = true;
    let got = InputSender::new(&fake)
        .send_input("x", InputType::default(), None)
        .await;
    assert!(matches!(got, Err(SessionError::Session(_))));
}

fn expecting(text: &str) -> ExpectOptions {
    ExpectOptions {
        expect_text: Some(text.into()),
        ..ExpectOptions::default()
    }
}

#[tokio::test(start_paused = true)]
async fn expect_immediate_match_sanitizes_keys() {
    let fake = Fake::new(vec![screen("Command [TL=00:00:00]:")]);
    let got = send_and_expect(&fake, r"look\r", &expecting("Command"))
        .await
        .unwrap();
    assert_eq!(got.matched_text.as_deref(), Some("Command"));
    assert!(got.matched() && !got.timed_out);
    assert_eq!(fake.sent(), ["look\r"]);
}

#[tokio::test(start_paused = true)]
async fn expect_regex_polls() {
    let mut fake = Fake::new(vec![screen("loading"), screen("sector 123 ready")]);
    fake.changed = true;
    let options = ExpectOptions {
        expect_regex: Some(r"sector \d+".into()),
        ..ExpectOptions::default()
    };
    let got = send_and_expect(&fake, "d", &options).await.unwrap();
    assert_eq!(got.matched_text.as_deref(), Some("sector 123"));
}

#[tokio::test(start_paused = true)]
async fn expect_without_expectation_and_timeouts() {
    let fake = Fake::new(vec![screen("a"), screen("b")]);
    let got = send_and_expect(&fake, "x", &ExpectOptions::default())
        .await
        .unwrap();
    assert!(!got.matched() && !got.timed_out);
    assert_eq!(got.screen, "b");
    assert_eq!(fake.waits.guard().len(), 1);

    // Unchanged screen, then a screen that keeps changing past the deadline.
    for changed in [false, true] {
        let mut fake = Fake::new(vec![screen("nope")]);
        fake.changed = changed;
        let options = ExpectOptions {
            timeout: Some(Duration::from_millis(50)),
            ..expecting("never")
        };
        let got = send_and_expect(&fake, "x", &options).await.unwrap();
        assert!(!got.matched() && got.timed_out);
        assert_eq!(got.screen, "nope");
    }
}

#[tokio::test(start_paused = true)]
async fn expect_empty_payload_and_raw_keys() {
    let fake = Fake::new(vec![screen("prompt")]);
    let got = send_and_expect(&fake, "", &expecting("prompt")).await;
    assert!(got.unwrap().matched());
    assert_eq!(fake.sent().len(), 0);
    let options = ExpectOptions {
        sanitize: false,
        ..expecting("prompt")
    };
    send_and_expect(&fake, "raw\x01bytes", &options)
        .await
        .unwrap();
    assert_eq!(fake.sent(), ["raw\x01bytes"]);
}

#[tokio::test(start_paused = true)]
async fn expect_errors() {
    let fake = Fake::new(vec![screen("")]);
    let bad = |regex: String| ExpectOptions {
        expect_regex: Some(regex),
        ..ExpectOptions::default()
    };
    let got = send_and_expect(&fake, "x", &bad("(".into())).await;
    assert!(matches!(got, Err(SessionError::Pattern(_))));
    for options in [
        bad("a".repeat(5000)),
        ExpectOptions {
            timeout: Some(MAX_TIMEOUT * 2),
            ..ExpectOptions::default()
        },
    ] {
        let got = send_and_expect(&fake, "x", &options).await;
        assert!(matches!(got, Err(SessionError::InvalidParameter(_))));
    }
    let long = "x".repeat(MAX_SEND_BYTES + 1);
    let got = send_and_expect(&fake, &long, &ExpectOptions::default()).await;
    assert!(matches!(got, Err(SessionError::InvalidParameter(_))));
    assert!(fake.sent().is_empty(), "nothing sent for a rejected call");

    let mut fake = Fake::new(vec![screen("")]);
    fake.send_fails = true;
    let got = send_and_expect(&fake, "x", &ExpectOptions::default()).await;
    assert!(matches!(got, Err(SessionError::Session(_))));
    fake.send_fails = false;
    fake.wait_fails = true;
    for options in [ExpectOptions::default(), expecting("zz")] {
        let got = send_and_expect(&fake, "x", &options).await;
        assert!(matches!(got, Err(SessionError::Session(_))));
    }
}

struct Bare;

#[async_trait]
impl Session for Bare {
    async fn wait_for_update(&self, _: Duration) -> Result<bool, BoxError> {
        Ok(false)
    }
    fn snapshot(&self) -> Snapshot {
        Snapshot::default()
    }
    async fn send(&self, _: &str) -> Result<(), BoxError> {
        Ok(())
    }
}

#[test]
fn sessions_default_to_connected_and_snapshots_round_trip() {
    assert!(Bare.is_connected());
    assert_eq!(Bare.seconds_until_idle(), None);
    let snapshot = prompt("p", true);
    let json = serde_json::to_string(&snapshot).unwrap();
    assert_eq!(serde_json::from_str::<Snapshot>(&json).unwrap(), snapshot);
}
