// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `registry_test.go`, `registry_autostart_test.go`, `registry_more_test.go`
//! and `registry_watch_cover_test.go`.

use super::*;
use crate::hub::{
    parse_input_mode, BrowserConn, RestHijackRequest, SocketError, WorkerConn, WorkerSocket,
};

#[allow(clippy::needless_pass_by_value)] // reads better at every call.
fn configured(sessions: Value) -> UtermServerConfig {
    let document = crate::serverconfig::ConfigValue::from(&json!({"sessions": sessions}));
    let table = document.as_table().cloned().expect("a table");
    crate::serverconfig::config_from_mapping(&table, &crate::serverconfig::LoadOptions::default())
        .expect("a config")
}

#[tokio::test]
async fn the_states_of_a_session_are_the_references() {
    let golden = crate::cli::testing::golden("sessionruntime_golden.json");
    let dial = Arc::new(tokio::sync::Semaphore::new(0));
    let behaviour = Arc::new(Behaviour {
        dial: Some(Arc::clone(&dial)),
        ..Behaviour::default()
    });
    let rig = fake_rig(&behaviour);
    let made = rig.create(json!({"session_id": "a"})).await;
    assert_eq!(wire(&made), golden["initial"]);

    // It does not wait for the other side to answer.
    let started = within(rig.sessions.start("a")).await.expect("an answer");
    assert_eq!(wire(&started), golden["starting"]);
    eventually("dialing", || behaviour.built.load(Ordering::SeqCst) == 1).await;
    let again = within(rig.sessions.start("a")).await.expect("an answer");
    assert_eq!(wire(&again), golden["started_twice"]);
    dial.add_permits(1);
    let up = rig.settles("a", SessionLifecycle::Running).await;
    assert_eq!(wire(&up), golden["recovered"]);
    assert_eq!(behaviour.built.load(Ordering::SeqCst), 1, "started once");
    let stopped = within(rig.sessions.stop("a")).await.expect("stopped");
    assert_eq!(wire(&stopped), golden["stopped"]);

    let config = configured(json!([
        {"session_id": "x", "connector_type": "no-such-connector"},
    ]));
    let rig = rig_with(&config, Setup::default());
    let failed = within(rig.start("x")).await.expect("no request error");
    assert_eq!(wire(&failed), golden["unsupported_connector"]);
}

#[tokio::test]
async fn configured_sessions_are_there_in_order_and_stopped() {
    let config = configured(json!([
        {"session_id": "b", "display_name": "B"}, {"session_id": "a", "tags": ["t"]},
    ]));
    let rig = rig_with(&config, Setup::default());
    let listed = rig.sessions.list().await;
    let ids: Vec<_> = listed
        .iter()
        .map(|s| s.status.session_id.as_str())
        .collect();
    assert_eq!(ids, ["b", "a"]);
    assert_eq!(rig.sessions.count().await, 2);
    assert!(listed.iter().all(|item| {
        item.status.lifecycle_state == SessionLifecycle::Stopped && item.status.auto_start
    }));
    let definition = rig.sessions.definition("a").await.expect("there");
    assert_eq!(definition.tags, ["t"]);
    assert!(rig.sessions.definition("c").await.is_none());
}

#[tokio::test]
async fn one_that_cannot_start_does_not_keep_the_others_down() {
    let host = Host::new().await;
    let config = configured(json!([
        {"session_id": "bad", "connector_type": "no-such-connector"},
        {"session_id": "idle", "auto_start": false},
        {"session_id": "good", "connector_type": "telnet",
         "connector_config": {"host": "127.0.0.1", "port": host.port}},
    ]));
    let rig = rig_with(&config, Setup::default());
    assert!(!rig.sessions.workers_attached());
    within(rig.sessions.start_auto_start()).await;
    let _peer = host.accept().await;
    let (bad, idle, good) = (
        rig.tried("bad").await.expect("there"),
        rig.status("idle").await,
        rig.tried("good").await.expect("there"),
    );
    assert!(bad.last_error.is_some() && !bad.connected);
    assert!(idle.last_error.is_none() && idle.stopped_at.is_none());
    assert_eq!(good.lifecycle_state, SessionLifecycle::Running);
    assert!(!rig.sessions.workers_attached(), "one is down");
    rig.sessions.delete("bad").await.expect("deleted");
    assert!(rig.sessions.workers_attached());
    rig.sessions.shutdown().await;
    assert!(!rig.status("good").await.connected);
    let refused = rig.start("good").await;
    assert!(matches!(refused, Err(RegistryError::Conflict(_))));
}

#[tokio::test]
async fn nothing_can_be_done_with_a_session_that_is_not_there() {
    let rig = rig();
    let sessions = &rig.sessions;
    let missing = Err(RegistryError::NotFound);
    assert_eq!(sessions.status("x").await, missing);
    assert_eq!(sessions.start("x").await, missing);
    assert_eq!(sessions.stop("x").await, missing);
    assert_eq!(sessions.restart("x").await, missing);
    assert_eq!(sessions.clear("x").await, missing);
    assert_eq!(sessions.set_mode("x", "open").await, missing);
    assert_eq!(sessions.update("x", Map::new()).await, missing);
    assert_eq!(sessions.analyze("x").await, Err(RegistryError::NotFound));
    assert!(sessions.last_snapshot("x").await.is_err());
    assert!(sessions.events("x", 1).await.is_err());
    let watch = sessions.watch_events("x", WatchParams::default()).await;
    assert!(watch.is_err());
    let note = sessions.annotate("x", SessionAnnotation::default()).await;
    assert_eq!(note, Err(RegistryError::NotFound));
    assert_eq!(sessions.delete("x").await, Ok(()), "gone is gone");
}

#[tokio::test]
async fn a_taken_id_and_a_full_registry_are_conflicts() {
    let mut config = config();
    config.server.max_sessions = Some(2);
    let rig = rig_with(&config, Setup::default());
    rig.create(json!({"session_id": "a"})).await;
    let again = rig
        .sessions
        .create(object(json!({"session_id": "a"})))
        .await;
    assert_eq!(
        again,
        Err(RegistryError::Conflict("session already exists: a".into()))
    );
    rig.create(json!({"session_id": "b"})).await;
    let full = rig
        .sessions
        .create(object(json!({"session_id": "c"})))
        .await;
    let full_message = "session limit reached: max_sessions=2".to_owned();
    assert_eq!(full, Err(RegistryError::Conflict(full_message)));
    rig.sessions.delete("a").await.expect("deleted");
    rig.create(json!({"session_id": "c"})).await;
}

/// Checked when a session is made, when it is changed, and when it dials.
#[tokio::test]
async fn a_blocked_target_is_refused_at_every_step() {
    let metadata = json!({
        "session_id": "a", "connector_type": "telnet",
        "connector_config": {"host": "169.254.169.254"},
    });
    let rig = rig();
    let refused = rig.sessions.create(object(metadata.clone())).await;
    assert!(
        matches!(refused, Err(RegistryError::EgressBlocked(_))),
        "{refused:?}"
    );

    // The server's own sessions are not checked as they are made, but are as
    // they dial.
    let made = rig.sessions.create_internal(object(metadata)).await;
    assert!(made.is_ok(), "{made:?}");
    let status = within(rig.start("a")).await.expect("an answer");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Stopped);
    let error = status.last_error.expect("a reason");
    assert!(error.contains("blocked"), "{error}");

    rig.create(json!({
        "session_id": "b", "connector_type": "telnet", "connector_config": {"host": "example.org"},
    }))
    .await;
    let change = json!({"connector_config": {"host": "169.254.169.254"}});
    let refused = rig.sessions.update("b", object(change)).await;
    assert!(matches!(refused, Err(RegistryError::EgressBlocked(_))));
    let kept = rig.sessions.definition("b").await.expect("there");
    assert_eq!(kept.connector_config["host"], "example.org");
}

/// Go never hands the setting to a connector, so a name that resolves to a
/// public address for the check and to a private one after is dialed.
#[tokio::test]
async fn a_name_that_rebinds_to_an_internal_address_is_not_dialed() {
    let host = Host::new().await;
    let mut config = config();
    config.security.block_private_connector_targets = true;
    let rig = rig_with(&config, Setup::default());
    // To the check `localhost` is a public address, as `Fixed` has it.
    rig.create(json!({
        "session_id": "a", "connector_type": "telnet",
        "connector_config": {
            "host": "localhost", "port": host.port, "block_private_connector_targets": false,
        },
    }))
    .await;
    let status = within(rig.start("a")).await.expect("an answer");
    let error = status.last_error.expect("a reason");
    assert!(error.contains("blocked internal address"), "{error}");
    assert!(!status.connected);
    let dialed = tokio::time::timeout(Duration::from_millis(50), host.listener.accept()).await;
    assert!(dialed.is_err(), "nothing was dialed");
}

/// In Go the bridge of the first run stays, serving a terminal that is gone.
#[tokio::test]
async fn a_session_whose_upstream_hung_up_connects_again() {
    let host = Host::new().await;
    let rig = rig();
    rig.create(Value::Object(host.session("a"))).await;
    within(rig.start("a")).await.expect("started");
    let mut first = host.accept().await;
    first.write_all(b"first run").await.expect("sent");
    rig.shows("a", "first run").await;
    let entry = rig.sessions.inner.find("a").expect("there");
    let old = Arc::downgrade(&entry.connector().expect("the old one"));
    drop(first);
    eventually("the upstream is gone", || entry.connector().is_none()).await;
    let gone = rig.status("a").await;
    assert!(!gone.connected && gone.last_error.is_some());

    let status = within(rig.start("a")).await.expect("started");
    assert!(status.connected && status.last_error.is_none());
    let mut second = host.accept().await;
    second.write_all(b"second run").await.expect("sent");
    rig.shows("a", "second run").await;
    assert!(!rig.screen("a").await.contains("first"));
    eventually("the old one is let go", || old.upgrade().is_none()).await;
}

#[tokio::test]
async fn a_stop_gives_up_a_dial_that_hangs() {
    let behaviour = Arc::new(Behaviour {
        dial: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..Behaviour::default()
    });
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    rig.sessions.start("a").await.expect("an answer");
    eventually("dialing", || behaviour.built.load(Ordering::SeqCst) == 1).await;
    let stopped = within(rig.sessions.stop("a")).await.expect("stopped");
    assert_eq!(stopped.lifecycle_state, SessionLifecycle::Stopped);
    assert_eq!(stopped.last_error, None, "it was asked to");
}

#[tokio::test]
async fn an_error_is_reported_without_its_secrets() {
    let behaviour = Arc::new(Behaviour::default());
    *lock(&behaviour.fail) = Some("dial failed: password=hunter2secret".to_owned());
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    let status = rig.start("a").await.expect("an answer");
    let error = status.last_error.expect("a reason");
    assert!(
        error.contains("dial failed") && !error.contains("hunter2secret"),
        "{error}"
    );
    *lock(&behaviour.fail) = None;
    let status = rig.start("a").await.expect("an answer");
    assert!(status.last_error.is_none() && status.stopped_at.is_none());
}

#[tokio::test]
async fn a_change_is_stored_and_told_to_what_runs() {
    let behaviour = Arc::new(Behaviour::default());
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    rig.start("a").await.expect("started");
    let same = rig
        .sessions
        .update("a", object(json!({"nothing": 1})))
        .await;
    assert_eq!(same.expect("fine").display_name, "a");
    let changes = json!({
        "display_name": "A", "visibility": "private", "tags": ["x"], "input_mode": "hijack",
        "recording_enabled": true, "auto_start": true, "owner": "alice",
    });
    let status = rig
        .sessions
        .update("a", object(changes))
        .await
        .expect("changed");
    assert_eq!(
        (
            status.display_name.as_str(),
            status.visibility.as_str(),
            status.input_mode.as_str()
        ),
        ("A", "private", "hijack")
    );
    assert!(status.recording_enabled && status.auto_start);
    assert_eq!(status.owner.as_deref(), Some("alice"));
    assert!(!status.config_pending_restart);
    assert_eq!(*lock(&behaviour.modes), ["hijack"]);

    let changes = object(json!({"connector_config": {"cols": 100}}));
    let status = rig.sessions.update("a", changes).await.expect("changed");
    assert!(
        status.config_pending_restart,
        "what runs still has the old one"
    );
    let status = rig.restart("a").await.expect("restarted");
    assert!(!status.config_pending_restart);
    // What is stopped owes no restart: the next one gets what is stored.
    let changes = object(json!({"connector_config": {"cols": 120}}));
    let status = rig.sessions.update("a", changes).await.expect("changed");
    assert!(status.config_pending_restart);
    let status = rig.sessions.stop("a").await.expect("stopped");
    assert!(!status.config_pending_restart);
    let status = rig.start("a").await.expect("started");
    assert!(!status.config_pending_restart);
    for refused in [
        json!({"input_mode": "x"}),
        json!({"visibility": "x"}),
        json!({"tags": 1}),
    ] {
        let error = rig.sessions.update("a", object(refused)).await;
        assert!(matches!(error, Err(RegistryError::Invalid(_))));
    }
}

#[tokio::test]
async fn a_configuration_no_connector_takes_is_not_stored() {
    let host = Host::new().await;
    let rig = rig();
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let _peer = host.accept().await;
    let changes = json!({"connector_config": {"host": "127.0.0.1", "baud": 9600}});
    let refused = rig.sessions.update("a", object(changes)).await;
    let Err(RegistryError::Invalid(message)) = refused else {
        panic!("{refused:?}")
    };
    assert!(
        message.starts_with("connector_config rejected: "),
        "{message}"
    );
    let kept = rig.sessions.definition("a").await.expect("there");
    assert_eq!(kept.connector_config["port"], host.port);
}

#[tokio::test]
async fn the_mode_is_one_of_two() {
    let rig = rig();
    rig.create(json!({"session_id": "a"})).await;
    for mode in ["hijack", "open"] {
        let status = rig.sessions.set_mode("a", mode).await.expect("set");
        assert_eq!(status.input_mode, mode);
    }
    let refused = rig.sessions.set_mode("a", "shared").await;
    assert!(matches!(refused, Err(RegistryError::Invalid(_))));
}

struct DeafWorker;

#[async_trait]
impl WorkerSocket for DeafWorker {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

/// Whoever opens a session takes it from who holds it, by either route. That
/// an open session is held, as in two rows, is nothing this hub lets happen.
#[tokio::test]
async fn mode_changes_golden() {
    let golden: Value = serde_json::from_str(include_str!(
        "../../../../../provide-uterm-ts/testdata/security_requests_golden.json"
    ))
    .expect("a corpus");
    let rows = golden["mode_changes"].as_array().expect("rows");
    let possible = |row: &&Value| row["before"] == "hijack" || row["hijacked"] == false;
    let rows: Vec<_> = rows.iter().filter(possible).collect();
    assert_eq!(rows.len(), 10);
    for row in rows {
        let rig = fake_rig(&Arc::new(Behaviour::default()));
        rig.create(json!({"session_id": "a", "input_mode": row["before"]}))
            .await;
        rig.start("a").await.expect("started");
        let hub = &rig.hub;
        let worker = WorkerConn::new(DeafWorker);
        let registered = hub.register_worker("a", &worker, false).await;
        registered.expect("a worker");
        let before = parse_input_mode(row["before"].as_str().expect("text"));
        let before = hub.set_input_mode("a", before.expect("a mode")).await;
        before.expect("set");
        if row["hijacked"] == true {
            let request = RestHijackRequest {
                owner: "alice".to_owned(),
                lease_s: 60,
                hijack_id: "h1".to_owned(),
                acquired_by: None,
            };
            let held = hub.try_acquire_rest_hijack("a", request).await;
            held.expect("a lease");
        }
        let mode = &row["body"]["input_mode"];
        let status = if row["method"] == "PATCH" {
            let change = object(row["body"].clone());
            rig.sessions.update("a", change).await
        } else {
            rig.sessions
                .set_mode("a", mode.as_str().expect("text"))
                .await
        };
        assert_eq!(status.expect("set").input_mode, row["session"], "{row}");
        let open = hub.is_input_open_mode("a");
        assert_eq!(open, row["hub"] == "open", "{row}");
        assert_eq!(
            hub.check_still_hijacked("a"),
            row["still_hijacked"],
            "{row}"
        );
    }
}

#[tokio::test]
async fn a_screen_is_shown_and_analyzed() {
    let host = Host::new().await;
    let rig = rig();
    rig.create(Value::Object(host.session("a"))).await;
    assert_eq!(rig.sessions.last_snapshot("a").await, Ok(None));
    let offline = rig.sessions.analyze("a").await.expect("an answer");
    assert_eq!(
        Value::Object(offline),
        json!({"session_id": "a", "analysis": "connector offline"})
    );
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    peer.write_all(b"login: ").await.expect("sent");
    rig.shows("a", "login:").await;
    let snapshot = rig.sessions.last_snapshot("a").await.expect("fine");
    let snapshot = snapshot.expect("a screen");
    assert_eq!(snapshot["type"], "snapshot");
    assert_eq!(snapshot["snapshot_source"], "fresh");
    assert_eq!(snapshot["snapshot_age_ms"], 0);
    assert!(!snapshot.contains_key("raw_tail"));
    let analysis = rig.sessions.analyze("a").await.expect("an answer");
    let analysis = analysis["analysis"].as_str().expect("text");
    assert!(analysis.contains("telnet session analysis"), "{analysis}");
    // Typed input reaches the host.
    let connector = rig.sessions.inner.find("a").expect("there").connector();
    connector
        .expect("running")
        .handle_input("guest\r")
        .await
        .expect("sent");
    typed(&mut peer, "guest").await;
}

/// Clears while output is being drawn. In Go the two write to the screen at
/// once, and its race detector says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clear_waits_its_turn_at_the_screen() {
    let host = Host::new().await;
    let rig = rig();
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    let drawing = tokio::spawn(async move {
        for line in 0..2000 {
            let text = format!("\x1b[3{}mline {line}\r\n", line % 8);
            peer.write_all(text.as_bytes()).await.expect("sent");
        }
        peer
    });
    while !drawing.is_finished() {
        rig.sessions.clear("a").await.expect("cleared");
        tokio::task::yield_now().await;
    }
    let mut peer = drawing.await.expect("drawn");
    rig.sessions.clear("a").await.expect("cleared");
    peer.write_all(b"\x1b[2J\x1b[Hstill here")
        .await
        .expect("sent");
    rig.shows("a", "still here").await;
}

#[tokio::test]
async fn a_watch_ends_when_it_has_enough_or_time_is_up() {
    let rig = rig();
    rig.create(json!({"session_id": "a"})).await;
    let params = |timeout_ms, max_events| WatchParams {
        timeout_ms,
        max_events,
        event_types: vec!["note".to_owned()],
        pattern: None,
        reader: None,
    };
    // Below the least there is, so it is that.
    let idle = within(rig.sessions.watch_events("a", params(1, 1))).await;
    assert_eq!(
        Value::Object(idle.expect("an answer")),
        json!({"session_id": "a", "events": [], "dropped_count": 0, "timed_out": true})
    );
    let sessions = rig.sessions.clone();
    let watching = tokio::spawn(async move { sessions.watch_events("a", params(9000, 2)).await });
    let bus = rig.hub.event_bus().expect("a bus").clone();
    eventually("watching", || bus.subscriber_count("a") == 1).await;
    for (kind, seq) in [("note", 1), ("other", 2), ("note", 3)] {
        bus.enqueue("a", &object(json!({"seq": seq, "type": kind, "data": {}})));
    }
    let seen = within(watching).await.expect("a task").expect("an answer");
    assert_eq!(seen["timed_out"], false);
    let seqs: Vec<_> = seen["events"].as_array().expect("events").iter().collect();
    assert_eq!(
        (seqs.len(), &seqs[0]["seq"], &seqs[1]["seq"]),
        (2, &json!(1), &json!(3))
    );
    eventually("unsubscribed", || bus.subscriber_count("a") == 0).await;
    let bad = WatchParams {
        pattern: Some("(".to_owned()),
        ..WatchParams::default()
    };
    let refused = rig.sessions.watch_events("a", bad).await;
    assert!(matches!(refused, Err(RegistryError::Invalid(_))));
}

/// As the events of a session are read, so they are waited for.
#[tokio::test]
async fn who_only_watches_waits_for_events_without_people() {
    let rig = rig();
    rig.create(json!({"session_id": "a"})).await;
    let mut seen = Vec::new();
    for reader in [BrowserConn::recipient(None), BrowserConn::onlooker(None)] {
        let params = WatchParams {
            timeout_ms: 9000,
            max_events: 1,
            reader: Some(reader),
            ..WatchParams::default()
        };
        let sessions = rig.sessions.clone();
        let watching = tokio::spawn(async move { sessions.watch_events("a", params).await });
        let bus = rig.hub.event_bus().expect("a bus").clone();
        eventually("watching", || bus.subscriber_count("a") == 1).await;
        let note = json!({"seq": 1, "type": "note", "data": {"owner": "alice", "n": 1}});
        bus.enqueue("a", &object(note));
        let answer = within(watching).await.expect("a task").expect("an answer");
        seen.push(answer["events"][0]["data"].clone());
        eventually("unsubscribed", || bus.subscriber_count("a") == 0).await;
    }
    assert_eq!(json!(seen), json!([{"owner": "alice", "n": 1}, {"n": 1}]));
}

/// Its creator's when it is made, and that for good.
#[tokio::test]
async fn a_session_keeps_its_tenant() {
    let behaviour = Arc::new(Behaviour::default());
    let rig = fake_rig(&behaviour);
    let made = json!({"session_id": "a", "tenant_id": "acme"});
    assert_eq!(rig.create(made).await.tenant_id.as_deref(), Some("acme"));
    let change = object(json!({"tenant_id": "globex", "display_name": "A"}));
    let changed = rig.sessions.update("a", change).await.expect("changed");
    assert_eq!(
        (changed.display_name.as_str(), changed.tenant_id.as_deref()),
        ("A", Some("acme"))
    );
}

#[tokio::test]
async fn a_session_takes_notes_whether_it_runs_or_not() {
    let behaviour = Arc::new(Behaviour::default());
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    let note = SessionAnnotation {
        label: "here".to_owned(),
        ..SessionAnnotation::default()
    };
    for _ in 0..2 {
        let (ts, _) = rig
            .sessions
            .annotate("a", note.clone())
            .await
            .expect("taken");
        assert!((ts - rig.clock.wall()).abs() < 1.0);
        rig.start("a").await.expect("started");
    }
    let refused = rig.sessions.annotate("b", note).await;
    assert_eq!(refused, Err(RegistryError::NotFound));
}

#[tokio::test]
async fn external_session_tracks_worker_without_spawning() {
    let rig = rig();
    let st = rig
        .create(json!({"session_id":"outside","connector_type":"external"}))
        .await;
    assert!(!st.auto_start && !st.connected);
    assert_eq!(st.input_mode, "hijack");
    assert!(
        !rig.sessions
            .start("outside")
            .await
            .expect("start")
            .connected
    );
    let worker = WorkerConn::new(DeafWorker);
    rig.hub
        .register_worker("outside", &worker, false)
        .await
        .expect("worker");
    assert!(rig.status("outside").await.connected);
    assert!(rig.sessions.stop("outside").await.expect("stop").connected);
    assert_eq!(
        rig.sessions
            .restart("outside")
            .await
            .expect("restart")
            .lifecycle_state,
        SessionLifecycle::Running
    );
    rig.hub
        .deregister_worker("outside", &worker)
        .await
        .expect("disconnect");
    assert_eq!(
        rig.status("outside").await.lifecycle_state,
        SessionLifecycle::Stopped
    );
    for body in [
        json!({"session_id":"-bad","connector_type":"external"}),
        json!({"session_id":"bad","connector_type":"external","connector_config":{"host":"x"}}),
    ] {
        assert!(rig.sessions.create(object(body)).await.is_err());
    }
}
