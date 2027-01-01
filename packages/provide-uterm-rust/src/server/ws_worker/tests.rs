// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The parts that need no connection. The routes are tested over sockets, in
//! `tests/server_ws*.rs` and `tests/server_hijack*.rs`.

use std::collections::HashSet;
use std::fs;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use serde_json::{json, Map, Value};

use super::frames::{build, WorkerFrame};
use super::gui::{button_mask, key_sym, Lenient};
use super::{sweeps, Ending};
#[cfg(unix)]
use crate::capturestate::{CaptureStateStore, RestoredScreen};
use crate::controlplane::memory::MemoryEngine;
use crate::controlplane::{self, Engine as _, ResumeTokenRecord};
use crate::hub::{
    ApprovalStatus, BrowserConn, BrowserSocket, HubError, InputOutcome, ManualClock, PolicyAction,
    PolicyContext, PolicyDecision, PolicyGate, PolicyGateError, Role, SocketError, TermHubConfig,
    WebSocketRejection, WorkerConn, WorkerSocket,
};
use crate::server::{
    encode_message, AppState, MemoryRegistry, ServerBuilder, ServerCore, SessionLifecycle,
    SessionRegistry as _,
};
use crate::serverconfig::{ConfigValue, ConnectorTypes, SessionDefinition, UtermServerConfig};

fn golden(name: &str) -> Value {
    let path = format!(
        "{}/../provide-uterm-ts/testdata/{name}_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[path = "part_tests.rs"]
mod parts;

struct Fixture {
    state: AppState,
    clock: Arc<ManualClock>,
    registry: Arc<MemoryRegistry>,
}

fn fixture(
    change: impl FnOnce(&mut UtermServerConfig),
    hub: impl FnOnce(&mut TermHubConfig),
    build: impl FnOnce(ServerBuilder) -> ServerBuilder,
) -> Fixture {
    let mut config = UtermServerConfig::default();
    config.sessions.clear();
    change(&mut config);
    let clock = Arc::new(ManualClock::new(1_000_000.0));
    clock.set_step(0.0);
    let shared = Arc::<ManualClock>::clone(&clock);
    let core = ServerCore::new(&config, shared, hub).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    let sessions = Arc::<MemoryRegistry>::clone(&registry);
    let server = build(ServerBuilder::new(config, core, sessions)).build();
    Fixture {
        state: server.state().clone(),
        clock,
        registry,
    }
}

#[test]
fn goldens_go_over_the_wire_as_recorded() {
    let golden = golden("wssend");
    let frames = golden["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 20);
    for case in frames {
        let payload = object(case["payload"].clone());
        assert_eq!(encode_message(&payload), case["wire"], "{}", case["name"]);
    }
}

#[test]
fn snapshots_match_the_reference() {
    let golden = golden("frames");
    for case in golden["snapshot"].as_array().unwrap() {
        let mut message = object(case["kwargs"].clone());
        message.insert("type".to_owned(), "snapshot".into());
        let Ok(Some(WorkerFrame::Snapshot(frame, _))) = build(message, 1.0, false) else {
            panic!("{}", case["name"]);
        };
        let frame = Value::Object(frame);
        assert_eq!(frame, case["frame"], "{}", case["name"]);
    }
    let status = object(json!({"type": "status", "state": "idle"}));
    let stamped = object(json!({"type": "status", "state": "idle", "ts": 5.0}));
    assert_eq!(
        build(status, 5.0, false),
        Ok(Some(WorkerFrame::Status(stamped)))
    );
}

#[test]
fn lenient_fields_match_the_reference() {
    let golden = golden("guiroutes");
    let body = |raw: &Value| Lenient(object(json!({"f": raw})));
    for case in golden["int_fields"].as_array().unwrap() {
        assert_eq!(json!(body(&case["raw"]).int("f")), case["value"], "{case}");
    }
    for case in golden["str_fields"].as_array().unwrap() {
        let read = body(&case["raw"]);
        assert_eq!(json!(read.text("f").unwrap_or("")), case["value"], "{case}");
    }
    for (name, sym) in golden["key_syms"].as_object().unwrap() {
        assert_eq!(json!(key_sym(name)), *sym, "{name}");
    }
    for (name, mask) in golden["button_masks"].as_object().unwrap() {
        assert_eq!(json!(button_mask(name)), *mask, "{name}");
    }
}

#[test]
fn refusals_have_a_code() {
    let refused = Ending::refused(&HubError::Rejected(WebSocketRejection::policy("full")));
    assert_eq!((refused.code, refused.reason.as_str()), (1008, "full"));
    let failed = Ending::refused(&HubError::ApprovalCapacity);
    assert_eq!(
        (failed.code, failed.reason.as_str()),
        (1011, "registration failed")
    );
}

/// Holds everything, as a request named after the command.
struct Hold;

#[async_trait::async_trait]
impl PolicyGate for Hold {
    async fn intercept_input(
        &self,
        command: &str,
        _: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        let mut decision = PolicyDecision::new(PolicyAction::Hold);
        decision.request_id = Some(command.trim().to_owned());
        decision.timeout_s = 60;
        Ok(decision)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

#[derive(Default)]
struct Wire(Mutex<Vec<String>>);

/// A socket that keeps what it is sent.
struct Socket(Arc<Wire>);

impl Wire {
    fn has(&self, text: &str) -> bool {
        self.0
            .lock()
            .unwrap()
            .iter()
            .any(|sent| sent.contains(text))
    }
}

#[async_trait::async_trait]
impl WorkerSocket for Socket {
    async fn send_text(&self, text: &str) -> Result<(), SocketError> {
        lock(&self.0 .0).push(text.to_owned());
        Ok(())
    }
}

#[async_trait::async_trait]
impl BrowserSocket for Socket {
    async fn send_text(&self, text: &str) -> Result<(), SocketError> {
        lock(&self.0 .0).push(text.to_owned());
        Ok(())
    }
}

/// A browser that waits for an approval nobody gives may type again.
#[tokio::test]
async fn the_sweep_releases_waiting_browsers() {
    let fixture = fixture(
        |_| {},
        |hub| hub.policy_gate = Some(Arc::new(Hold)),
        |builder| builder,
    );
    let hub = &fixture.state.hub;
    let wire = Arc::new(Wire::default());
    let worker = WorkerConn::new(Socket(Arc::default()));
    hub.register_worker("w", &worker, false).await.unwrap();
    let browser = BrowserConn::new(Socket(Arc::clone(&wire)));
    let registered = hub.register_browser("w", &browser, Role::Admin, false);
    registered.await.unwrap();
    let taken = hub.acquire_ws_hijack_and_pause("w", &browser).await;
    assert!(taken.is_ok());
    let typed = hub.submit_browser_input("w", &browser, "ls\r").await;
    assert_eq!(typed.unwrap(), InputOutcome::Held);
    let pending = |id: &str| {
        let request = fixture.state.hub.approvals().get(id);
        request.is_some_and(|request| request.status == ApprovalStatus::Pending)
    };
    fixture.state.hub.cleanup_expired_approvals().await;
    assert!(pending("ls"));
    assert!(!wire.has("approval_resolved"));

    fixture.clock.set_monotonic(61.0);
    fixture.clock.set_wall(1_000_061.0);
    fixture.state.hub.cleanup_expired_approvals().await;
    assert!(wire.has("approval_resolved"));
    assert!(!pending("ls"));
    // What it types is judged again, not kept behind the dead request.
    let taken = hub.acquire_ws_hijack_and_pause("w", &browser).await;
    assert!(taken.is_ok() || hub.is_current_dashboard_owner("w", &browser));
    let typed = hub.submit_browser_input("w", &browser, "pwd\r").await;
    assert_eq!(typed.unwrap(), InputOutcome::Held);
    assert!(pending("pwd"));
}

#[tokio::test]
async fn idle_workers_are_disconnected() {
    let fixture = fixture(|config| config.session_idle_timeout_s = 60, |_| {}, |b| b);
    let hub = &fixture.state.hub;
    let worker = WorkerConn::new(Socket(Arc::default()));
    hub.register_worker("w", &worker, false).await.unwrap();
    hub.touch_activity("w");
    fixture.clock.set_monotonic(59.0);
    sweeps::idle_sessions(fixture.state.clone()).await;
    assert!(hub.has_worker_socket("w"));
    fixture.clock.set_monotonic(61.0);
    sweeps::idle_sessions(fixture.state.clone()).await;
    assert!(!hub.has_worker_socket("w"));
}

#[tokio::test]
async fn stopped_sessions_are_kept_for_a_while() {
    let fixture = fixture(|config| config.session_retention_s = 60, |_| {}, |b| b);
    let document = json!({"session_id": "s", "connector_type": "shell"});
    let known = ConnectorTypes::default();
    let session = SessionDefinition::from_value(&ConfigValue::from(&document), &known);
    fixture.registry.insert(session.unwrap());
    let mut status = fixture.registry.status("s").await.unwrap();
    status.lifecycle_state = SessionLifecycle::Stopped;
    for (stopped_at, expired) in [(None, false), (Some(41.0), false), (Some(40.0), true)] {
        status.stopped_at = stopped_at;
        assert_eq!(sweeps::is_expired(&status, 100.0, 60.0), expired);
    }
    status.lifecycle_state = SessionLifecycle::Running;
    assert!(!sweeps::is_expired(&status, 100.0, 60.0));
    // One that never ran has no time to go by.
    sweeps::expired_sessions(fixture.state.clone()).await;
    assert!(fixture.registry.definition("s").await.is_some());
}

#[tokio::test(start_paused = true)]
async fn the_periodic_sweep_reaps_only_old_rows() {
    let engine = Arc::new(MemoryEngine::new(controlplane::Config::default()));
    let shared = Arc::<MemoryEngine>::clone(&engine);
    let keep_a_minute = |config: &mut UtermServerConfig| {
        config.control_plane.reap_retention_s = 60;
        config.control_plane.reap_interval_s = 10;
    };
    let fixture = fixture(keep_a_minute, |_| {}, |b| b.control_plane(shared));
    let mut change = engine.begin().unwrap();
    let mut row = ResumeTokenRecord {
        token_value: "old".to_owned(),
        session_id: "s".to_owned(),
        role: "viewer".to_owned(),
        created_at: 1.0,
        expires_at: 1_000_000.0 - 61.0,
        was_hijack_owner: false,
        revoked_at: None,
        holder: None,
    };
    change.token_store().create_resume_token(&row).unwrap();
    row.token_value = "recent".to_owned();
    row.expires_at += 2.0;
    change.token_store().create_resume_token(&row).unwrap();
    change.commit().unwrap();

    let remaining = || {
        let mut read = engine.begin().unwrap();
        ["old", "recent"].map(|key| read.token_store().get_resume_token(key).unwrap().is_some())
    };
    let (_, loops) = sweeps::add(crate::server::RouteGroup::new(&fixture.state)).finish();
    let (stop, signal) = tokio::sync::watch::channel(false);
    let mut tasks = tokio::task::JoinSet::new();
    for run in loops {
        tasks.spawn(run(fixture.state.clone(), signal.clone()));
    }
    tokio::time::sleep(Duration::from_secs(9)).await;
    assert_eq!(remaining(), [true, true]);
    // The sweep hands the database operation to the blocking pool.
    tokio::time::timeout(Duration::from_secs(5), async {
        while remaining()[0] {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the first scheduled sweep should remove the old row");
    assert_eq!(remaining(), [false, true]);
    stop.send_replace(true);
    while let Some(result) = tasks.join_next().await {
        result.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ended_capture_sessions_are_kept_for_their_days() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000_000.0));
    let shared = Arc::<ManualClock>::clone(&clock);
    let store = CaptureStateStore::new(dir.path().join("state"), false, 1, 10, shared);
    let store = Arc::new(store);
    let id = "pam-ann-capture-1-2";
    let document = json!({
        "session_id": id, "connector_type": "pty_capture", "tags": ["pam"],
        "connector_config": {"socket_path": "/run/uterm-capture/s.sock"},
    });
    let known = ConnectorTypes::default();
    let session = SessionDefinition::from_value(&ConfigValue::from(&document), &known);
    store.track(session.unwrap(), "i");
    let screen = RestoredScreen {
        screen: "bye".to_owned(),
        cols: 80,
        rows: 24,
    };
    store.save_screen(id, screen, &[]);
    store.end(id);
    let kept = Arc::clone(&store);
    let fixture = fixture(|_| {}, |_| {}, |b| b.capture_state(kept));
    for (days, left) in [(0.5, 1), (3.0, 0)] {
        clock.set_wall(1_000_000.0 + days * 86_400.0);
        sweeps::previous_sessions(fixture.state.clone()).await;
        assert_eq!(store.previous_sessions().len(), left, "{days}");
    }
}

#[test]
fn recordings_expire_at_the_retention_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recording.jsonl");
    fs::write(&path, b"{}\n").unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let cutoff = modified + Duration::from_secs(60);
    let before = cutoff - Duration::from_nanos(1);

    sweeps::delete_recordings(dir.path(), 60.0, before, &HashSet::new());
    assert!(path.try_exists().unwrap());
    sweeps::delete_recordings(dir.path(), 60.0, cutoff, &HashSet::new());
    assert!(!path.try_exists().unwrap());
}

#[test]
fn old_recordings_are_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let files = ["old.jsonl", "new.jsonl", "old.txt"].map(|name| dir.path().join(name));
    let now = SystemTime::now();
    for path in &files {
        let file = fs::File::create(path).unwrap();
        let is_old = path.file_stem().unwrap() == "old";
        let age = Duration::from_secs(if is_old { 100 } else { 10 });
        file.set_modified(now - age).unwrap();
    }
    let folder = dir.path().join("folder.jsonl");
    fs::create_dir(&folder).unwrap();
    sweeps::delete_recordings(dir.path(), 60.0, now, &HashSet::new());
    let left = files.map(|path| path.exists());
    assert_eq!((left, folder.exists()), ([false, true, true], true));
    sweeps::delete_recordings(&dir.path().join("absent"), 0.0, now, &HashSet::new());
}

#[tokio::test]
async fn only_enabled_local_retention_removes_recording_files() {
    use crate::serverconfig::RecordingStoreType::{Local, Memory, Null};

    for (store, retention_s, keep) in [
        (Local, 0, true),
        (Memory, 60, true),
        (Null, 60, true),
        (Local, 60, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stopped.jsonl");
        fs::File::create(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        let recording = |config: &mut UtermServerConfig| {
            config.recording.store_type = store;
            config.recording.retention_s = retention_s;
            config.recording.directory = dir.path().to_owned();
        };
        let fixture = fixture(recording, |_| {}, |builder| builder);
        sweeps::recordings(fixture.state.clone()).await;
        assert_eq!(path.try_exists().unwrap(), keep, "{store:?} {retention_s}");
    }
}

/// The reference's corpus of what retention takes, and what it leaves because
/// somebody still writes it.
#[tokio::test]
async fn a_session_that_is_alive_keeps_its_recording() {
    let corpus = golden("recordingsweep");
    let retention_s = corpus["retention_s"].as_i64().unwrap();
    let rows = corpus["sweeps"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    for row in rows {
        let dir = tempfile::tempdir().unwrap();
        let recording = |config: &mut UtermServerConfig| {
            config.recording.retention_s = retention_s;
            config.recording.directory = dir.path().to_owned();
        };
        let fixture = fixture(recording, |_| {}, |builder| builder);
        for (id, lifecycle) in row["sessions"].as_object().unwrap() {
            let document = json!({"session_id": id, "connector_type": "shell"});
            let known = ConnectorTypes::default();
            let session = SessionDefinition::from_value(&ConfigValue::from(&document), &known);
            fixture.registry.insert(session.unwrap());
            let mut all = SessionLifecycle::ALL.into_iter();
            let lifecycle = all.find(|state| lifecycle == state.as_str()).unwrap();
            fixture.registry.set_lifecycle(id, lifecycle);
        }
        let ages = row["ages_s"].as_object().unwrap();
        for (name, age) in ages {
            let file = fs::File::create(dir.path().join(name)).unwrap();
            let age = Duration::from_secs(age.as_u64().unwrap());
            file.set_modified(SystemTime::now() - age).unwrap();
        }
        sweeps::recordings(fixture.state.clone()).await;
        let names = ages.keys();
        let deleted: Vec<_> = names
            .filter(|name| !dir.path().join(name).exists())
            .collect();
        assert_eq!(json!(deleted), row["deleted"], "{}", row["name"]);
    }
}

fn anything() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        ".{0,8}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::vec(("[xy]|.{0,3}", inner), 0..4)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    /// What is passed on has the declared types whatever came in.
    #[test]
    fn snapshots_are_well_formed(fields in prop::collection::vec(
        ("screen|cursor|cols|rows|raw_tail|prompt_detected|ts|chunks_read|x", anything()), 0..8)
    ) {
        let mut message: Map<_, _> = fields.into_iter().collect();
        message.insert("type".to_owned(), "snapshot".into());
        if let Ok(built) = build(message, 1.0, false) {
            let Some(WorkerFrame::Snapshot(frame, _)) = built else {
                return Err(TestCaseError::fail("not a snapshot"));
            };
            prop_assert!(frame["screen"].is_string());
            prop_assert!(frame["cols"].as_i64() >= Some(1) && frame["rows"].as_i64() >= Some(1));
            prop_assert!(frame["cursor"].as_object().is_some_and(|c| c.values().all(Value::is_i64)));
            prop_assert!(frame["ts"].as_f64().is_some_and(f64::is_finite));
            prop_assert!(frame["raw_tail"].is_null() || frame["raw_tail"].is_string());
            prop_assert!(!frame.contains_key("x"));
            // It can be read back.
            let text = Value::Object(frame.clone()).to_string();
            prop_assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), Value::Object(frame));
        }
    }
}
