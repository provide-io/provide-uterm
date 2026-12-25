// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reconnection, fault injection and close attribution, against the `CPython`
//! corpora and the Go conformance vectors, with the Go port's unit tests.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use provide_uterm::transports::*;
use serde_json::{json, Value};
use tokio::sync::Notify;

const TIMEOUT: Duration = Duration::from_millis(250);

fn corpus(path: &str) -> Value {
    let path = format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).expect(&path)).expect(&path)
}

fn cases<'a>(doc: &'a Value, section: &str, want: usize) -> &'a [Value] {
    let cases = doc[section].as_array().unwrap();
    assert_eq!(cases.len(), want, "{section}");
    cases
}

fn seconds(value: &Value) -> Duration {
    Duration::from_secs_f64(value.as_f64().unwrap())
}

/// The scripted failures of the corpus generators.
fn fault(name: &str) -> Result<(), TransportError> {
    Err(match name {
        "ok" => return Ok(()),
        "connection" => io::Error::from(io::ErrorKind::ConnectionAborted).into(),
        "refused" => io::Error::from(io::ErrorKind::ConnectionRefused).into(),
        "os" => io::Error::other("host unreachable").into(),
        "value" => TransportError::Other("the caller's own bug".to_owned()),
        "closed" => {
            let close = TransportClose::new(CloseInitiator::Remote).with_reason("bye");
            TransportClosedError::new("Connection closed", close).into()
        }
        "denied" => TransportError::HostKeyRejected("changed".to_owned()),
        other => panic!("unknown fault {other}"),
    })
}

type Log = Arc<Mutex<Vec<Value>>>;

/// A transport that logs what it is asked and fails as told.
struct Fake {
    log: Log,
    name: String,
    connect: &'static str,
    faults: Mutex<VecDeque<&'static str>>,
    close_fails: bool,
    connected: Mutex<bool>,
    /// Holds `connect` back until notified.
    gate: Option<Arc<Notify>>,
}

impl Fake {
    fn log(&self, entry: Value) {
        self.log.lock().unwrap().push(entry);
    }

    fn next_fault(&self) -> &'static str {
        self.faults.lock().unwrap().pop_front().unwrap_or("ok")
    }
}

impl ConnectionTransport for Fake {
    fn connect<'a>(&'a self, _: &'a str, _: u16, _: &'a ConnectOptions) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            self.log(json!(["connect", self.connect]));
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            fault(self.connect)?;
            *self.connected.lock().unwrap() = true;
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            *self.connected.lock().unwrap() = false;
            if self.close_fails {
                self.log(json!(["close", self.name, "raised"]));
                return fault("os");
            }
            self.log(json!(["close", self.name]));
            Ok(())
        })
    }

    fn send<'a>(&'a self, _: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            let next = self.next_fault();
            self.log(json!(["send", self.name, next]));
            fault(next)
        })
    }

    fn receive(&self, _: usize, _: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            fault(self.next_fault())?;
            Ok(self.name.clone().into_bytes())
        })
    }

    fn is_connected(&self) -> bool {
        *self.connected.lock().unwrap()
    }
}

/// How one scripted run differs from "everything works".
#[derive(Clone, Default)]
struct Script {
    connects: Vec<&'static str>,
    /// The faults of each session's operations.
    faults: Vec<Vec<&'static str>>,
    close_fails: bool,
    gates: Vec<Option<Arc<Notify>>>,
}

fn reconnecting(
    policy: ReconnectPolicy,
    script: Script,
    hook: bool,
) -> (ReconnectingTransport, Log) {
    let log = Log::default();
    let made = AtomicUsize::new(0);
    let shared = Arc::clone(&log);
    let factory: TransportFactory = Box::new(move || {
        let index = made.fetch_add(1, Ordering::SeqCst);
        Arc::new(Fake {
            log: Arc::clone(&shared),
            name: format!("session-{index}"),
            connect: script.connects.get(index).copied().unwrap_or("ok"),
            faults: Mutex::new(script.faults.get(index).cloned().unwrap_or_default().into()),
            close_fails: script.close_fails,
            connected: Mutex::new(false),
            gate: script.gates.get(index).cloned().flatten(),
        })
    });
    let (sleeps, hooks) = (Arc::clone(&log), Arc::clone(&log));
    let options = ReconnectingOptions {
        policy,
        sleep: Some(Box::new(move |delay| {
            let entry = json!(["sleep", delay.as_secs_f64()]);
            sleeps.lock().unwrap().push(entry);
            Box::pin(std::future::ready(()))
        })),
        on_reconnect: hook.then(|| -> ReconnectHook {
            Box::new(move |_| {
                let mut log = hooks.lock().unwrap();
                let connects = log.iter().filter(|e| e[0] == "connect").count();
                log.push(json!(["hook", format!("session-{}", connects - 1)]));
            })
        }),
        is_retryable: None,
    };
    (ReconnectingTransport::new(factory, options).unwrap(), log)
}

fn policy(max_retries: u32, base: f64, max: f64) -> ReconnectPolicy {
    ReconnectPolicy {
        max_retries,
        base_backoff: Duration::from_secs_f64(base),
        max_backoff: Duration::from_secs_f64(max),
    }
}

async fn connect(transport: &impl ConnectionTransport) -> Result<(), TransportError> {
    transport.connect("h", 1, &ConnectOptions::default()).await
}

#[test]
fn schedules_match_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/reconnect_golden.json");
    let default = ReconnectPolicy::default();
    assert_eq!(doc["defaults"]["max_retries"], default.max_retries);
    assert_eq!(
        seconds(&doc["defaults"]["base_backoff_s"]),
        default.base_backoff
    );
    assert_eq!(
        seconds(&doc["defaults"]["max_backoff_s"]),
        default.max_backoff
    );
    for case in cases(&doc, "schedules", 6) {
        let policy = ReconnectPolicy {
            max_retries: 0,
            base_backoff: seconds(&case["base_backoff_s"]),
            max_backoff: seconds(&case["max_backoff_s"]),
        };
        for (attempt, want) in (0..).zip(cases(case, "delays", 12)) {
            assert_eq!(
                policy.delay(attempt),
                seconds(want),
                "{} #{attempt}",
                case["name"]
            );
        }
    }
    // Go's shift overflows here and Python's power raises.
    for attempt in [32, 33, 64, 65, 2000, u32::MAX] {
        assert_eq!(default.delay(attempt), default.max_backoff, "#{attempt}");
    }
}

#[test]
fn failures_are_classified_as_in_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/reconnect_golden.json");
    for case in cases(&doc, "classification", 16) {
        use io::ErrorKind as Kind;
        let io = |kind: Kind| TransportError::from(io::Error::from(kind));
        let error = match case["error"].as_str().unwrap() {
            "ConnectionError" => fault("closed").unwrap_err(),
            "BrokenPipeError" => io(Kind::BrokenPipe),
            "ConnectionResetError" => io(Kind::ConnectionReset),
            "ConnectionRefusedError" => io(Kind::ConnectionRefused),
            "ConnectionAbortedError" => io(Kind::ConnectionAborted),
            "OSError" => fault("os").unwrap_err(),
            "TimeoutError" => io(Kind::TimedOut),
            "FileNotFoundError" => io(Kind::NotFound),
            "PermissionError" => io(Kind::PermissionDenied),
            "InterruptedError" => io(Kind::Interrupted),
            // Whatever is not an OS error is a defect, not a drop.
            other => TransportError::Other(other.to_owned()),
        };
        assert_eq!(error.is_retryable(), case["retryable"], "{}", case["name"]);
    }
    assert!(TransportError::NotConnected.is_retryable());
    assert!(!fault("denied").unwrap_err().is_retryable());
}

#[tokio::test]
async fn sequences_match_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/reconnect_golden.json");
    let drops = |n: usize| vec![vec!["connection"]; n];
    // The inputs of gen_reconnect_golden.py, which the corpus does not record.
    let default = policy(5, 0.5, 30.0);
    let with = |faults: Vec<Vec<&'static str>>| Script {
        faults,
        ..Script::default()
    };
    let refused = |connects: &[&'static str]| Script {
        connects: connects.to_vec(),
        ..Script::default()
    };
    let inputs = [
        (default, with(vec![]), true),
        (default, with(drops(1)), true),
        (default, with(vec![vec!["os"]]), true),
        (default, with(vec![vec!["value"]]), true),
        (default, with(drops(2)), true),
        (policy(2, 0.5, 30.0), with(drops(6)), true),
        (policy(2, 0.5, 30.0), refused(&["refused"; 6]), true),
        (policy(2, 0.5, 30.0), refused(&["refused"]), true),
        (
            policy(1, 0.5, 30.0),
            Script {
                faults: drops(1),
                ..refused(&["ok", "refused", "refused", "refused"])
            },
            true,
        ),
        (policy(0, 0.5, 30.0), with(drops(1)), true),
        (policy(5, 0.0, 30.0), with(drops(1)), true),
        (policy(3, 4.0, 1.0), with(drops(3)), true),
        (
            default,
            Script {
                close_fails: true,
                ..with(drops(1))
            },
            true,
        ),
        (default, with(drops(1)), false),
    ];
    let sequences = cases(&doc, "sequences", inputs.len());
    for (case, (policy, script, hook)) in sequences.iter().zip(inputs) {
        let (transport, log) = reconnecting(policy, script, hook);
        let result = match connect(&transport).await {
            Ok(()) => transport.send(b"hello").await,
            Err(error) => Err(error),
        };
        assert_eq!(
            Value::from(log.lock().unwrap().clone()),
            case["log"],
            "{}",
            case["name"]
        );
        let message = result.err().map(|error| error.to_string());
        assert_eq!(json!(message), case["message"], "{}", case["name"]);
    }
}

#[tokio::test]
async fn the_close_that_caused_a_reconnect_is_kept() {
    let script = Script {
        faults: vec![vec!["closed"]],
        ..Script::default()
    };
    let (transport, _) = reconnecting(policy(1, 0.0, 0.0), script, false);
    connect(&transport).await.unwrap();
    assert_eq!(transport.last_close(), None);
    let got = transport.receive(4096, TIMEOUT).await.unwrap();
    assert_eq!(got, b"session-1", "the retry reads from the new connection");
    assert_eq!(transport.last_close().unwrap().reason, "bye");
    assert!(transport.is_connected());
    transport.disconnect().await.unwrap();
    assert!(!transport.is_connected());
}

#[tokio::test]
async fn an_untyped_failure_leaves_no_last_close_and_exhaustion_keeps_it() {
    let once = |fault| Script {
        faults: vec![vec![fault]],
        ..Script::default()
    };
    let (transport, _) = reconnecting(policy(1, 0.0, 0.0), once("connection"), false);
    connect(&transport).await.unwrap();
    transport.send(b"x").await.unwrap();
    assert_eq!(transport.last_close(), None);

    let (transport, _) = reconnecting(policy(0, 0.0, 0.0), once("closed"), false);
    connect(&transport).await.unwrap();
    let error = transport.send(b"x").await.unwrap_err();
    assert!(matches!(
        error,
        TransportError::RetriesExhausted {
            phase: RetryPhase::Reconnect,
            ..
        }
    ));
    let source = std::error::Error::source(&error).unwrap().to_string();
    assert_eq!(source, "Connection closed (remote close bye)");
    assert_eq!(transport.last_close().unwrap().reason, "bye");
    assert!(!transport.is_connected());
}

#[tokio::test]
async fn a_failure_that_would_repeat_is_not_retried() {
    let script = Script {
        connects: vec!["denied"],
        ..Script::default()
    };
    let (transport, log) = reconnecting(ReconnectPolicy::default(), script, false);
    let error = connect(&transport).await.unwrap_err();
    assert!(matches!(error, TransportError::HostKeyRejected(_)));
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn nothing_works_before_connect() {
    let (transport, _) = reconnecting(ReconnectPolicy::default(), Script::default(), false);
    let error = transport.send(b"x").await.unwrap_err();
    assert!(matches!(error, TransportError::NotConnected));
    let error = transport.receive(1, TIMEOUT).await.unwrap_err();
    assert!(matches!(error, TransportError::NotConnected));
    transport.disconnect().await.unwrap();
    assert!(transport.inner().is_none() && !transport.is_connected());
}

/// Go's port has a send and a receive each open a connection, leaking one.
#[tokio::test]
async fn a_send_and_a_receive_share_one_reconnect() {
    let gate = Arc::new(Notify::new());
    let script = Script {
        faults: vec![vec!["closed", "closed"]],
        gates: vec![None, Some(Arc::clone(&gate))],
        ..Script::default()
    };
    let (transport, log) = reconnecting(policy(3, 0.0, 0.0), script, false);
    connect(&transport).await.unwrap();
    // The new connection comes up only once both have seen the old one fail.
    let (sent, received, ()) =
        tokio::join!(transport.send(b"x"), transport.receive(1, TIMEOUT), async {
            gate.notify_one();
        });
    sent.unwrap();
    assert_eq!(received.unwrap(), b"session-1");
    let log = log.lock().unwrap();
    assert_eq!(
        log.iter().filter(|e| e[0] == "connect").count(),
        2,
        "{log:?}"
    );
}

/// Go's port installs the connection anyway, after the caller hung up.
#[tokio::test]
async fn a_disconnect_during_a_reconnect_wins() {
    let gate = Arc::new(Notify::new());
    let script = Script {
        faults: vec![vec!["closed"]],
        gates: vec![None, Some(Arc::clone(&gate))],
        ..Script::default()
    };
    let (transport, log) = reconnecting(policy(3, 0.0, 0.0), script, false);
    connect(&transport).await.unwrap();
    let (sent, ()) = tokio::join!(transport.send(b"x"), async {
        transport.disconnect().await.unwrap();
        gate.notify_one();
    });
    assert!(matches!(sent, Err(TransportError::NotConnected)));
    assert!(!transport.is_connected() && transport.inner().is_none());
    let last = log.lock().unwrap().last().cloned();
    assert_eq!(last, Some(json!(["close", "session-1"])), "not leaked");
}

#[test]
fn an_unreasonable_policy_is_refused() {
    let day = Duration::from_secs(24 * 60 * 60);
    let default = ReconnectPolicy::default();
    for policy in [
        ReconnectPolicy {
            max_retries: MAX_RETRIES_LIMIT + 1,
            ..default
        },
        ReconnectPolicy {
            max_backoff: day * 2,
            ..default
        },
    ] {
        let options = ReconnectingOptions {
            policy,
            ..ReconnectingOptions::default()
        };
        let factory: TransportFactory = Box::new(|| Arc::new(TelnetTransport::new()));
        let error = ReconnectingTransport::new(factory, options).err().unwrap();
        assert!(matches!(error, TransportError::InvalidParameter { .. }));
    }
}

/// Counts its reads, so that a swap would show.
#[derive(Default)]
struct Counting {
    calls: Mutex<Vec<Value>>,
    reads: AtomicUsize,
    connected: Mutex<bool>,
}

impl ConnectionTransport for Counting {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        let origin = options.ws.origin.as_ref().map(|_| "origin");
        let options: Vec<_> = origin.into_iter().collect();
        let call = json!(["connect", host, port, options]);
        self.calls.lock().unwrap().push(call);
        *self.connected.lock().unwrap() = true;
        Box::pin(std::future::ready(Ok(())))
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        self.calls.lock().unwrap().push(json!(["disconnect"]));
        *self.connected.lock().unwrap() = false;
        Box::pin(std::future::ready(Ok(())))
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        self.calls.lock().unwrap().push(json!(["send", data]));
        Box::pin(std::future::ready(Ok(())))
    }

    fn receive(&self, _: usize, _: Duration) -> TransportFuture<'_, Vec<u8>> {
        let read = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(std::future::ready(Ok(format!("read-{read}").into_bytes())))
    }

    fn is_connected(&self) -> bool {
        *self.connected.lock().unwrap()
    }
}

fn chaos(disconnect_every: u64, timeout_every: u64, label: &str) -> ChaosConfig {
    ChaosConfig {
        disconnect_every_n_receives: disconnect_every,
        timeout_every_n_receives: timeout_every,
        label: label.to_owned(),
        ..ChaosConfig::default()
    }
}

#[tokio::test(start_paused = true)]
async fn chaos_schedules_match_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/chaos_golden.json");
    // The inputs of gen_chaos_golden.py, which the corpus does not record.
    let inputs = [
        chaos(0, 0, ""),
        chaos(3, 0, ""),
        chaos(0, 2, ""),
        chaos(1, 0, ""),
        chaos(2, 2, ""),
        chaos(3, 2, ""),
        chaos(2, 0, "flaky-bbs"),
        chaos(2, 0, ""),
    ];
    for (case, config) in cases(&doc, "schedules", 8).iter().zip(inputs) {
        let transport = ChaosTransport::new(Counting::default(), config);
        connect(&transport).await.unwrap();
        for want in cases(case, "outcomes", 7) {
            let got = match transport.receive(4096, TIMEOUT).await {
                Ok(data) => json!({
                    "kind": if data.is_empty() { "timeout" } else { "data" },
                    "data": String::from_utf8(data).unwrap(),
                }),
                Err(error) => json!({
                    "kind": "disconnect",
                    "message": error.to_string(),
                    "connected_after": transport.is_connected(),
                }),
            };
            assert_eq!(&got, want, "{}", case["name"]);
        }
    }
}

#[tokio::test]
async fn chaos_delegates_everything_else() {
    let doc = corpus("provide-uterm-ts/testdata/chaos_golden.json");
    let want = &doc["delegation"];
    let transport = ChaosTransport::new(Counting::default(), ChaosConfig::default());
    assert_eq!(transport.is_connected(), want["connected_before"]);
    let options = ConnectOptions {
        ws: WsOptions {
            origin: Some("https://app.example.org".to_owned()),
            ..WsOptions::default()
        },
        ..ConnectOptions::default()
    };
    transport
        .connect("bbs.example.org", 2323, &options)
        .await
        .unwrap();
    transport.send(b"ls\r").await.unwrap();
    assert_eq!(transport.is_connected(), want["connected_after_connect"]);
    transport.disconnect().await.unwrap();
    assert_eq!(transport.is_connected(), want["connected_after_disconnect"]);
    let calls = transport.inner().calls.lock().unwrap().clone();
    assert_eq!(Value::from(calls), want["calls"]);
}

/// The paused clock advances by exactly what the wrapper sleeps.
#[tokio::test(start_paused = true)]
async fn chaos_delays_match_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/chaos_golden.json");
    let want = &doc["jitter"];
    let bound = seconds(&want["jitter_bound_s"]);
    let delays = |config: ChaosConfig| async move {
        let transport = ChaosTransport::new(Counting::default(), config);
        let mut delays = Vec::new();
        for _ in 0..4 {
            let start = tokio::time::Instant::now();
            transport.receive(4096, TIMEOUT).await.unwrap();
            delays.push(start.elapsed());
        }
        delays
    };
    let jittered = ChaosConfig {
        max_jitter: bound,
        ..ChaosConfig::default()
    };
    let first = delays(jittered.clone()).await;
    // The clock ticks in milliseconds, so a sleep may round up by one.
    let limit = bound + Duration::from_millis(1);
    assert!(
        first.iter().all(|d| !d.is_zero() && *d <= limit),
        "{first:?}"
    );
    assert_eq!(delays(jittered.clone()).await, first, "a seed repeats");
    let other = ChaosConfig {
        seed: 99,
        ..jittered
    };
    assert_ne!(delays(other).await, first);
    assert_eq!(delays(ChaosConfig::default()).await, [Duration::ZERO; 4]);
    let timeouts = delays(chaos(0, 1, "")).await;
    assert_eq!(timeouts[0], seconds(&want["timeout_delays_s"][0]));
}

#[test]
fn close_summaries_and_attribution_match_the_vectors() {
    let doc = corpus("provide-uterm-go/transports/testdata/behavior_vectors.json");
    let doc = &doc["close_cases"];
    for case in cases(doc, "summary", 25) {
        let initiator = match case["initiator"].as_str().unwrap() {
            "local" => CloseInitiator::Local,
            "remote" => CloseInitiator::Remote,
            _ => CloseInitiator::Unknown,
        };
        let mut close = TransportClose::new(initiator)
            .with_reason(case["reason"].as_str().unwrap())
            .with_detail(case["detail"].as_str().unwrap());
        close.code = case["code"]
            .as_u64()
            .map(|code| u16::try_from(code).unwrap());
        assert_eq!(close.summary(), case["summary"]);
    }
    let frame = |value: &Value| {
        value.as_object().map(|frame| WsCloseFrame {
            code: u16::try_from(frame["code"].as_u64().unwrap()).unwrap(),
            reason: frame["reason"].as_str().unwrap().to_owned(),
        })
    };
    for case in cases(doc, "websocket", 5) {
        let close = close_from_ws_frames(
            frame(&case["received"]).as_ref(),
            frame(&case["sent"]).as_ref(),
            case["received_then_sent"].as_bool().unwrap_or(false),
            case["detail"].as_str().unwrap(),
        );
        assert_eq!(
            close.initiator.as_str(),
            case["initiator"],
            "{}",
            case["name"]
        );
        assert_eq!(json!(close.code), case["code"], "{}", case["name"]);
        assert_eq!(
            close.reason,
            case["reason"].as_str().unwrap(),
            "{}",
            case["name"]
        );
        assert_eq!(
            close.detail,
            case["detail"].as_str().unwrap(),
            "{}",
            case["name"]
        );
    }
}

#[tokio::test]
async fn an_injected_disconnect_matches_its_vector() {
    let doc = corpus("provide-uterm-go/transports/testdata/behavior_vectors.json");
    for case in cases(&doc["close_cases"], "chaos", 1) {
        let transport = ChaosTransport::new(Counting::default(), chaos(1, 0, ""));
        let error = transport.receive(1, TIMEOUT).await.unwrap_err();
        let TransportError::Closed(error) = error else {
            panic!("want a close, got {error:?}");
        };
        assert_eq!(error.close.initiator.as_str(), case["initiator"]);
        assert_eq!(json!(error.close.code), case["code"]);
        assert_eq!(error.close.reason, case["reason"].as_str().unwrap());
    }
}
