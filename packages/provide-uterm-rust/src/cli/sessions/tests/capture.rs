// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `capture_keeper_test.go`, `capture_socket_mode_test.go` and
//! `registry_capture_test.go`: a kept session outlives the server while its
//! login does.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use tokio::net::UnixStream;

use super::*;
use crate::pty::CHANNEL_STDOUT;

const ID: &str = "pam-suokki-capture-5-6";

/// Somewhere to keep sessions, private as the store wants it, with a short
/// path as a socket wants it.
struct Dir(tempfile::TempDir);

impl Dir {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("ut")
            .tempdir_in("/tmp")
            .expect("a directory");
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(dir.path(), private).expect("private");
        Self(dir)
    }

    fn state(&self) -> PathBuf {
        self.0.path().join("state")
    }

    fn socket(&self) -> String {
        self.0.path().join("cap.sock").display().to_string()
    }

    fn live(&self, id: &str) -> Value {
        let path = self.state().join("live").join(format!("{id}.json"));
        let raw = std::fs::read(path).expect("a live file");
        serde_json::from_slice(&raw).expect("json")
    }

    fn saved(&self, id: &str) -> String {
        let live = self.live(id);
        live["screen"]["ansi"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

fn kept_with(
    dir: &Dir,
    config: &UtermServerConfig,
    persist: bool,
) -> (Rig, Arc<CaptureStateStore>) {
    let clock = Arc::new(ManualClock::new(1_700_000_000.0));
    let store = CaptureStateStore::new(dir.state(), persist, 7, 100, clock);
    let store = Arc::new(store);
    let setup = Setup {
        capture_state: Some(Arc::clone(&store)),
        ..Setup::default()
    };
    (rig_with(config, setup), store)
}

fn kept(dir: &Dir) -> (Rig, Arc<CaptureStateStore>) {
    kept_with(dir, &config(), true)
}

fn session(id: &str, socket: &str) -> Value {
    json!({
        "session_id": id, "display_name": "suokki (pts/3) [live]",
        "connector_type": "pty_capture", "connector_config": {"socket_path": socket},
        "visibility": "operator",
    })
}

/// Writes to the session what its login shows.
async fn show(socket: &str, text: &str) {
    let mut stream = UnixStream::connect(socket).await.expect("a socket");
    let mut frame = vec![CHANNEL_STDOUT];
    frame.extend(u32::try_from(text.len()).expect("short").to_be_bytes());
    frame.extend(text.as_bytes());
    stream.write_all(&frame).await.expect("sent");
}

#[tokio::test]
async fn a_kept_session_is_written_as_it_is_made_and_changed() {
    let dir = Dir::new();
    let (rig, _) = kept(&dir);
    rig.create(session(ID, "/run/c/s.sock")).await;
    assert_eq!(dir.live(ID)["session"]["visibility"], "operator");
    let changes = object(json!({"visibility": "private", "display_name": "renamed"}));
    rig.sessions.update(ID, changes).await.expect("changed");
    rig.sessions.set_mode(ID, "hijack").await.expect("set");
    let written = &dir.live(ID)["session"];
    assert_eq!(written["visibility"], "private");
    assert_eq!(written["display_name"], "renamed");
    assert_eq!(written["input_mode"], "hijack");
}

#[tokio::test]
async fn other_sessions_are_not_written() {
    let dir = Dir::new();
    let (rig, _) = kept(&dir);
    rig.create(session("not-a-pam-id", "/run/c/s.sock")).await;
    rig.create(json!({"session_id": ID, "connector_type": "shell"}))
        .await;
    assert!(!dir.state().join("live").exists());
}

#[tokio::test]
async fn a_session_that_stops_leaves_its_last_screen() {
    let dir = Dir::new();
    let (rig, store) = kept(&dir);
    rig.create(session(ID, &dir.socket())).await;
    rig.sessions.start(ID).await.expect("started");
    show(&dir.socket(), "$ exit").await;
    rig.shows(ID, "$ exit").await;
    rig.sessions.stop(ID).await.expect("stopped");
    assert!(dir.saved(ID).contains("$ exit"));
    // The screen carries over to the next run.
    rig.sessions.start(ID).await.expect("started");
    show(&dir.socket(), " again").await;
    rig.shows(ID, "again").await;
    rig.sessions.delete(ID).await.expect("deleted");
    let live = dir.state().join("live").join(format!("{ID}.json"));
    assert!(!live.exists());
    let ended = store.previous_session(ID).expect("kept");
    assert!(ended.screen.expect("a screen").contains("again"));
}

#[tokio::test]
async fn a_screen_is_saved_once_output_settles() {
    let dir = Dir::new();
    let (rig, _) = kept(&dir);
    rig.create(session(ID, &dir.socket())).await;
    rig.sessions.start(ID).await.expect("started");
    let entry = rig.sessions.inner.find(ID).expect("there");
    let keeper = entry.keeper.clone().expect("kept");
    let written = |keeper: Arc<CaptureKeeper>| async move { keeper.written().await };

    keeper.save_if_due();
    assert_eq!(dir.saved(ID), "", "no output yet");
    show(&dir.socket(), "painted").await;
    rig.shows(ID, "painted").await;
    keeper.output();
    rig.clock.set_monotonic(0.1);
    keeper.save_if_due();
    written(Arc::clone(&keeper)).await;
    assert_eq!(dir.saved(ID), "", "in the middle of a burst");
    rig.clock.set_monotonic(0.3);
    keeper.save_if_due();
    written(Arc::clone(&keeper)).await;
    assert!(dir.saved(ID).contains("painted"));

    show(&dir.socket(), " again").await;
    rig.shows(ID, "again").await;
    keeper.output();
    rig.clock.set_monotonic(0.8);
    keeper.save_if_due();
    written(Arc::clone(&keeper)).await;
    assert!(!dir.saved(ID).contains("again"), "too soon after the last");
    rig.clock.set_monotonic(1.8);
    keeper.save_if_due();
    written(keeper).await;
    assert!(dir.saved(ID).contains("again"));
    rig.sessions.stop(ID).await.expect("stopped");
}

/// The configured mode is the server's say, whatever the session asks for.
#[tokio::test]
async fn a_capture_socket_has_the_servers_mode() {
    let dir = Dir::new();
    let rig = rig();
    let mut asked = session("cap", &dir.socket());
    asked["connector_config"]["socket_mode"] = "0666".into();
    rig.create(asked).await;
    let status = rig.sessions.start("cap").await.expect("started");
    assert!(status.connected, "{status:?}");
    let mode = std::fs::metadata(dir.socket())
        .expect("a socket")
        .permissions();
    let wanted = config().pam.capture_socket_mode.bits();
    assert_eq!(mode.mode() & 0o777, wanted & 0o777);
    rig.sessions.stop("cap").await.expect("stopped");
    assert!(!Path::new(&dir.socket()).exists());
}

/// What a server that stopped has left of session `id`.
async fn before_a_restart(dir: &Dir, id: &str) {
    let (rig, store) = kept(dir);
    rig.create(session(id, &dir.socket())).await;
    let changes = object(json!({"visibility": "private", "owner": "suokki"}));
    rig.sessions.update(id, changes).await.expect("changed");
    let screen = crate::capturestate::RestoredScreen {
        screen: "\x1b[1mdeck\x1b[0m\r\nline two".to_owned(),
        cols: 30,
        rows: 5,
    };
    store.save_screen(id, screen, &["scrolled".to_owned()]);
    rig.sessions.shutdown().await;
}

#[tokio::test]
async fn a_login_that_ended_meanwhile_is_a_previous_session() {
    let dir = Dir::new();
    // No process started at the dawn of time.
    let id = format!("pam-suokki-capture-{}-1", std::process::id());
    before_a_restart(&dir, &id).await;
    let (rig, store) = kept(&dir);
    rig.sessions
        .restore_capture_sessions(&PamConfig::default())
        .await;
    assert_eq!(rig.sessions.count().await, 0);
    let ended = store.previous_session(&id).expect("kept");
    assert_eq!(ended.scrollback, ["scrolled"]);
}

#[tokio::test]
async fn a_restored_session_has_its_owner_and_its_screen() {
    let dir = Dir::new();
    before_a_restart(&dir, ID).await;
    let (rig, store) = kept(&dir);
    let record = store.load_live().pop().expect("a record");
    assert!(rig.sessions.inner.adopt(&store, record.clone()));
    let definition = rig.sessions.definition(ID).await.expect("restored");
    assert_eq!(definition.owner.as_deref(), Some("suokki"));
    assert_eq!(definition.visibility.as_str(), "private");
    let entry = rig.sessions.inner.find(ID).expect("there");
    let recorder = entry.recorder.as_ref().expect("a recorder");
    assert_eq!(recorder.instance(), record.recording_instance);

    let started = rig.sessions.start(ID).await.expect("started");
    assert!(started.connected, "{started:?}");
    let screen = rig.sessions.last_snapshot(ID).await.expect("fine");
    let screen = screen.expect("a screen");
    assert_eq!((&screen["cols"], &screen["rows"]), (&json!(30), &json!(5)));
    assert!(screen["screen"].as_str().expect("text").starts_with("deck"));
    show(&dir.socket(), "\r\nback").await;
    rig.shows(ID, "back").await;
    // One that is there already is left as it is.
    assert!(!rig.sessions.inner.adopt(&store, record));
    rig.sessions.shutdown().await;
}

#[tokio::test]
async fn a_socket_outside_the_trusted_directory_is_not_bound() {
    let dir = Dir::new();
    before_a_restart(&dir, ID).await;
    let (rig, store) = kept(&dir);
    let pam = PamConfig {
        capture_socket_dir: Some("/run/elsewhere".to_owned()),
        ..PamConfig::default()
    };
    rig.sessions.restore_capture_sessions(&pam).await;
    assert_eq!(rig.sessions.count().await, 0);
    assert!(store.previous_summary(ID).is_some());
}

#[tokio::test]
async fn without_persistence_the_live_files_are_left_alone() {
    let dir = Dir::new();
    before_a_restart(&dir, ID).await;
    let (rig, _) = kept_with(&dir, &config(), false);
    rig.sessions
        .restore_capture_sessions(&PamConfig::default())
        .await;
    assert_eq!(rig.sessions.count().await, 0);
    assert_eq!(dir.live(ID)["session"]["session_id"], ID);
}

/// Whoever owns the session of a login learns the size of its terminal later
/// than the login is known.
#[tokio::test]
async fn a_running_capture_takes_a_new_size_but_not_another_socket() {
    let dir = Dir::new();
    let (rig, _) = kept(&dir);
    rig.create(session(ID, &dir.socket())).await;
    rig.sessions.start(ID).await.expect("started");
    let wide = "x".repeat(90);
    show(&dir.socket(), &wide).await;
    rig.shows(ID, &format!("{}\n", "x".repeat(80))).await;
    let update = |config: Value| {
        let change = object(json!({"connector_config": config}));
        rig.sessions.update(ID, change)
    };
    let sized = json!({"socket_path": dir.socket(), "cols": 132});
    let status = update(sized.clone()).await.expect("changed");
    assert!(!status.config_pending_restart, "it is applied");
    rig.shows(ID, &wide).await;

    let elsewhere = json!({"socket_path": format!("{}2", dir.socket()), "cols": 132});
    let status = update(elsewhere).await.expect("changed");
    assert!(status.config_pending_restart, "only a restart binds it");
    let status = update(sized).await.expect("changed");
    assert!(!status.config_pending_restart, "it is as it runs again");
    let refused = update(json!({"socket_path": dir.socket(), "cols": 0})).await;
    assert!(matches!(refused, Err(RegistryError::Invalid(_))));
    rig.sessions.stop(ID).await.expect("stopped");
}
