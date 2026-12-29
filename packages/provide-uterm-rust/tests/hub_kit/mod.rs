// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fakes and helpers shared by the hub tests.

// Every test binary compiles this module and none uses all of it.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use provide_uterm::controlchannel::{Chunk, Decoder, DecoderOptions};
use provide_uterm::hub::{
    BrowserConn, BrowserSocket, Event, HijackSession, InMemoryResumeStore, ManualClock,
    OutputPolicyGate, PolicyAction, PolicyContext, PolicyDecision, PolicyGate, PolicyGateError,
    Principal, PrincipalRef, ResumeSession, ResumeStoreError, ResumeTokenStore, Role, SocketError,
    TelemetryEvent, TelemetrySink, TermHub, TermHubConfig, TunnelSender, WorkerConn, WorkerSocket,
    WorkerTermState,
};
use provide_uterm::redaction::RedactionRule;
use serde_json::{Map, Value};
use tokio::sync::Semaphore;

pub(crate) const NOW: f64 = 1000.0;
pub(crate) const WALL: f64 = 5000.0;

pub(crate) fn golden(name: &str) -> Value {
    let path = format!(
        "{}/../provide-uterm-ts/testdata/{name}_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

pub(crate) fn cases<'a>(golden: &'a Value, key: &str) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert!(!cases.is_empty(), "{key}");
    cases
}

pub(crate) fn object(value: Value) -> Event {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// Everything that happened, in order, across all fakes of a test.
pub(crate) type Log = Arc<Mutex<Vec<String>>>;

fn decode(sent: &[String]) -> Vec<Event> {
    let mut decoder = Decoder::new(DecoderOptions::default());
    let mut out = Vec::new();
    for text in sent {
        for chunk in decoder.feed(text).unwrap() {
            out.push(match chunk {
                Chunk::Data(data) => object(serde_json::json!({"type": "data", "data": data})),
                Chunk::Control(frame) | Chunk::Garbled(frame) => frame,
            });
        }
    }
    out
}

/// What a fake socket does with writes.
#[derive(Default)]
pub(crate) struct Wire {
    pub(crate) sent: Mutex<Vec<String>>,
    pub(crate) fail: AtomicBool,
    /// Whoever reads it is there to watch only.
    pub(crate) only_watches: AtomicBool,
    pub(crate) closed: Mutex<Vec<(u16, String)>>,
    /// Writes wait for a permit while this is set.
    pub(crate) stall: Mutex<Option<Arc<Semaphore>>>,
    pub(crate) log: Mutex<Option<(String, Log)>>,
}

impl Wire {
    async fn write(&self, text: &str) -> Result<(), SocketError> {
        let stall = self.stall.lock().unwrap().clone();
        if let Some(stall) = stall {
            stall.acquire().await.unwrap().forget();
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(SocketError("dead".to_owned()));
        }
        self.sent.lock().unwrap().push(text.to_owned());
        if let Some((name, log)) = &*self.log.lock().unwrap() {
            log.lock().unwrap().push(name.clone());
        }
        Ok(())
    }

    /// Makes writes wait until the returned semaphore gets permits.
    pub(crate) fn stall(&self) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        *self.stall.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    pub(crate) fn unblock(&self) {
        *self.stall.lock().unwrap() = None;
    }

    pub(crate) fn die(&self) {
        self.fail.store(true, Ordering::SeqCst);
    }

    pub(crate) fn raw(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    pub(crate) fn frames(&self) -> Vec<Event> {
        decode(&self.raw())
    }

    /// Frames sent since the last call.
    pub(crate) fn take(&self) -> Vec<Event> {
        decode(&std::mem::take(&mut *self.sent.lock().unwrap()))
    }

    pub(crate) fn types(&self) -> Vec<String> {
        self.frames().iter().map(kind).collect()
    }

    pub(crate) fn of_type(&self, wanted: &str) -> Vec<Event> {
        let mut frames = self.frames();
        frames.retain(|f| kind(f) == wanted);
        frames
    }

    /// Terminal data, joined.
    pub(crate) fn data(&self) -> String {
        self.of_type("data")
            .iter()
            .map(|f| f["data"].as_str().unwrap().to_owned())
            .collect()
    }

    pub(crate) fn closes(&self) -> Vec<(u16, String)> {
        self.closed.lock().unwrap().clone()
    }

    pub(crate) fn log_as(&self, name: &str, log: &Log) {
        *self.log.lock().unwrap() = Some((name.to_owned(), Arc::clone(log)));
    }
}

pub(crate) fn kind(frame: &Event) -> String {
    frame["type"].as_str().unwrap().to_owned()
}

struct FakeBrowser {
    wire: Arc<Wire>,
    principal: Option<PrincipalRef>,
}

#[async_trait]
impl BrowserSocket for FakeBrowser {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.wire.write(payload).await
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        self.wire
            .closed
            .lock()
            .unwrap()
            .push((code, reason.to_owned()));
        Ok(())
    }

    fn principal(&self) -> Option<PrincipalRef> {
        self.principal.clone()
    }

    fn only_watches(&self) -> bool {
        self.wire.only_watches.load(Ordering::SeqCst)
    }
}

pub(crate) struct FakeWorker {
    wire: Arc<Wire>,
    tunnel: bool,
}

#[async_trait]
impl WorkerSocket for FakeWorker {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.wire.write(payload).await
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        let close = (code, reason.to_owned());
        self.wire.closed.lock().unwrap().push(close);
        if self.wire.fail.load(Ordering::SeqCst) {
            return Err(SocketError("dead".to_owned()));
        }
        Ok(())
    }

    fn tunnel(&self) -> Option<&dyn TunnelSender> {
        self.tunnel.then_some(self)
    }
}

#[async_trait]
impl TunnelSender for FakeWorker {
    async fn send_input(&self, data: &str) -> Result<(), SocketError> {
        self.wire.write(&format!("input:{data}")).await
    }

    async fn send_http_control(&self, msg: &Event) -> Result<(), SocketError> {
        self.wire.write(&format!("http:{}", kind(msg))).await
    }
}

pub(crate) fn browser_as(principal: Option<PrincipalRef>) -> (BrowserConn, Arc<Wire>) {
    let wire = Arc::new(Wire::default());
    let socket = FakeBrowser {
        wire: Arc::clone(&wire),
        principal,
    };
    (BrowserConn::new(socket), wire)
}

pub(crate) fn browser() -> (BrowserConn, Arc<Wire>) {
    browser_as(None)
}

pub(crate) fn principal(subject: &str, roles: &[&str]) -> PrincipalRef {
    PrincipalRef::Principal(Principal {
        subject_id: subject.to_owned(),
        roles: roles
            .iter()
            .map(|r| (*r).to_owned())
            .collect::<BTreeSet<_>>(),
        claims: Map::new(),
        tenant_id: None,
    })
}

pub(crate) fn worker() -> (WorkerConn, Arc<Wire>) {
    let wire = Arc::new(Wire::default());
    let conn = WorkerConn::new(FakeWorker {
        wire: Arc::clone(&wire),
        tunnel: false,
    });
    (conn, wire)
}

pub(crate) fn tunnel_worker() -> (WorkerConn, Arc<Wire>) {
    let wire = Arc::new(Wire::default());
    let conn = WorkerConn::new(FakeWorker {
        wire: Arc::clone(&wire),
        tunnel: true,
    });
    (conn, wire)
}

/// A hub with a manual clock at [`NOW`]/[`WALL`] that logs its callbacks.
pub(crate) struct Kit {
    pub(crate) hub: TermHub,
    pub(crate) clock: Arc<ManualClock>,
    /// Metrics, hijack changes, telemetry and named wires.
    pub(crate) log: Log,
}

struct LogSink(Log);

#[async_trait]
impl TelemetrySink for LogSink {
    async fn emit(&self, event: TelemetryEvent) -> Result<(), PolicyGateError> {
        self.0.lock().unwrap().push(format!(
            "telemetry:{}:{}",
            event.event_type,
            Value::Object(event.metadata)
        ));
        Err(PolicyGateError("ignored".to_owned()))
    }
}

pub(crate) fn kit() -> Kit {
    kit_with(|_| {})
}

pub(crate) fn kit_with(configure: impl FnOnce(&mut TermHubConfig)) -> Kit {
    let clock = Arc::new(ManualClock::new(WALL));
    clock.set_monotonic(NOW);
    let log = Log::default();
    let (metrics, changes) = (Arc::clone(&log), Arc::clone(&log));
    let next_id = AtomicU64::new(1);
    let mut config = TermHubConfig {
        clock: Some(clock.clone()),
        on_metric: Some(Arc::new(move |name, _| {
            metrics.lock().unwrap().push(format!("metric:{name}"));
        })),
        on_hijack_changed: Some(Arc::new(move |_, enabled, owner| {
            let entry = format!("changed:{enabled}:{}", owner.unwrap_or("-"));
            changes.lock().unwrap().push(entry);
            Ok(())
        })),
        telemetry_sink: Some(Arc::new(LogSink(Arc::clone(&log)))),
        id_gen: Some(Arc::new(move || {
            format!("id{}", next_id.fetch_add(1, Ordering::SeqCst))
        })),
        ..TermHubConfig::default()
    };
    configure(&mut config);
    Kit {
        hub: TermHub::new(config).unwrap(),
        clock,
        log,
    }
}

impl Kit {
    pub(crate) fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    pub(crate) async fn worker(&self, id: &str) -> (WorkerConn, Arc<Wire>) {
        let (conn, wire) = worker();
        self.hub.register_worker(id, &conn, false).await.unwrap();
        (conn, wire)
    }

    pub(crate) async fn browser(&self, id: &str, role: Role) -> (BrowserConn, Arc<Wire>) {
        let (conn, wire) = browser();
        self.hub
            .register_browser(id, &conn, role, false)
            .await
            .unwrap();
        (conn, wire)
    }

    pub(crate) fn state(&self, id: &str) -> WorkerTermState {
        self.hub.registry().get(id).unwrap()
    }

    pub(crate) fn edit(&self, id: &str, change: impl FnOnce(&mut WorkerTermState)) {
        let mut state = self
            .hub
            .registry()
            .get(id)
            .unwrap_or_else(|| WorkerTermState::new(NOW));
        change(&mut state);
        self.hub.registry().put(id, state);
    }

    /// Input that is stuck on its way to the worker, reserving it.
    pub(crate) async fn stuck_input(
        &self,
        id: &str,
        ws: &BrowserConn,
        wire: &Wire,
    ) -> (Arc<Semaphore>, tokio::task::JoinHandle<bool>) {
        let gate = wire.stall();
        let (hub, id, ws) = (self.hub.clone(), id.to_owned(), ws.clone());
        let sending = tokio::spawn(async move {
            let msg = object(serde_json::json!({"type": "input", "data": "stuck"}));
            hub.send_browser_owned_input(&id, &ws, None, &msg)
                .await
                .is_ok()
        });
        settle().await;
        assert!(!sending.is_finished());
        (gate, sending)
    }
}

/// Lets every other task run until it waits. Tests run on one thread.
pub(crate) async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// Starts `work` and checks that it has to wait.
pub(crate) async fn blocked<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let task = tokio::spawn(work);
    settle().await;
    assert!(!task.is_finished());
    task
}

pub(crate) fn session(id: &str, expires_at: f64) -> HijackSession {
    HijackSession {
        hijack_id: id.to_owned(),
        owner: "operator".to_owned(),
        lease_expires_at: expires_at,
        acquired_at: 0.0,
        last_heartbeat: 0.0,
        acquired_by: None,
    }
}

/// Decides by the first word that occurs in the input.
#[derive(Default)]
pub(crate) struct WordGate {
    pub(crate) words: Vec<(&'static str, PolicyAction)>,
    pub(crate) request_id: Option<&'static str>,
    pub(crate) seen: Mutex<Vec<(String, PolicyContext)>>,
    pub(crate) broken: AtomicBool,
}

impl WordGate {
    pub(crate) fn new(words: &[(&'static str, PolicyAction)]) -> Arc<Self> {
        Arc::new(Self {
            words: words.to_vec(),
            ..Self::default()
        })
    }

    pub(crate) fn judged(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|(data, _)| data.clone()).collect()
    }
}

#[async_trait]
impl PolicyGate for WordGate {
    async fn intercept_input(
        &self,
        data: &str,
        context: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        self.seen
            .lock()
            .unwrap()
            .push((data.to_owned(), context.clone()));
        if self.broken.load(Ordering::SeqCst) {
            return Err(PolicyGateError("gate down".to_owned()));
        }
        let action = self
            .words
            .iter()
            .find(|(word, _)| data.contains(word))
            .map_or(PolicyAction::Allow, |(_, action)| *action);
        Ok(PolicyDecision {
            request_id: self.request_id.map(str::to_owned),
            ..PolicyDecision::new(action)
        })
    }
}

/// Redacts `secret` for viewers and nothing for others; can break.
#[derive(Default)]
pub(crate) struct ViewerGate {
    pub(crate) asked: AtomicU64,
    pub(crate) broken: AtomicBool,
}

#[async_trait]
impl OutputPolicyGate for ViewerGate {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        assert_eq!(context.action.as_deref(), Some("output"));
        if self.broken.load(Ordering::SeqCst) {
            return Err(PolicyGateError("gate down".to_owned()));
        }
        Ok(match context.role {
            Some(Role::Operator | Role::Admin) => Vec::new(),
            _ => vec![RedactionRule::new("secret", "***")],
        })
    }
}

/// An in-memory store whose operations can fail or stall.
pub(crate) struct FlakyStore {
    pub(crate) inner: InMemoryResumeStore,
    pub(crate) fail_create: AtomicBool,
    pub(crate) fail_mark: AtomicBool,
    pub(crate) stall_mark: Mutex<Option<Arc<Semaphore>>>,
    pub(crate) stall_create: Mutex<Option<Arc<Semaphore>>>,
}

impl FlakyStore {
    pub(crate) fn new() -> Arc<Self> {
        let clock = Arc::new(ManualClock::new(WALL));
        clock.set_monotonic(NOW);
        Arc::new(Self {
            inner: InMemoryResumeStore::new(clock),
            fail_create: AtomicBool::new(false),
            fail_mark: AtomicBool::new(false),
            stall_mark: Mutex::default(),
            stall_create: Mutex::default(),
        })
    }

    async fn pass(stall: &Mutex<Option<Arc<Semaphore>>>) {
        let gate = stall.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
    }
}

#[async_trait]
impl ResumeTokenStore for FlakyStore {
    async fn create(
        &self,
        worker_id: &str,
        role: Role,
        ttl_s: f64,
        holder: Option<&str>,
    ) -> Result<String, ResumeStoreError> {
        Self::pass(&self.stall_create).await;
        if self.fail_create.load(Ordering::SeqCst) {
            return Err(ResumeStoreError("disk full".to_owned()));
        }
        self.inner.create(worker_id, role, ttl_s, holder).await
    }

    async fn get(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        self.inner.get(token).await
    }

    async fn consume(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        self.inner.consume(token).await
    }

    async fn mark_hijack_owner(&self, token: &str, is_owner: bool) -> Result<(), ResumeStoreError> {
        Self::pass(&self.stall_mark).await;
        if self.fail_mark.load(Ordering::SeqCst) {
            return Err(ResumeStoreError("disk full".to_owned()));
        }
        self.inner.mark_hijack_owner(token, is_owner).await
    }

    async fn revoke(&self, token: &str) -> Result<(), ResumeStoreError> {
        self.inner.revoke(token).await
    }
}
