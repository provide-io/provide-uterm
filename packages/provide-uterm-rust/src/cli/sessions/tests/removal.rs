// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `registry_reservation_test.go` and `registry_recording_retire_test.go`.

use super::super::lifecycle::EMPTY_GRACE_S;
use super::*;
use crate::server::{WebhookManager as _, WebhookRequest};
use crate::tunnel::Store as _;

#[tokio::test]
async fn hosted_diagnostics_report_stop_failure_without_session_or_error_text() {
    use crate::testlog::logged;

    let data = std::fs::read_to_string("../../spec/hosted_diagnostics.json").unwrap();
    let fixture: Value = serde_json::from_str(&data).unwrap();
    let id = fixture["marker"].as_str().unwrap();
    let detail = fixture["error_detail"].as_str().unwrap();
    let event = fixture["connector_stop_event"].as_str().unwrap();
    let behaviour = Arc::new(Behaviour {
        stop_error: Some(detail.to_owned()),
        ..Behaviour::default()
    });
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": id, "auto_start": true}))
        .await;
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 1);
    let before = logged(event).len();
    rig.sessions.stop(id).await.expect("stopped");
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 0);
    let messages = logged(event);
    assert_eq!(messages.len(), before + 1);
    let last = &messages[before];
    assert!(!last.contains(id));
    assert!(!last.contains(detail));
}

fn left_over(store: &InMemoryStore, id: &str) {
    store.start_session(id, &Map::new()).expect("started");
    store
        .append_events(id, &[object(json!({"event": "read", "data": "old"}))])
        .expect("written");
}

#[tokio::test]
async fn a_new_session_reads_nothing_of_an_older_one() {
    let rig = rig();
    left_over(&rig.store, "a");
    assert!(rig.store.recording_meta("a").expect("meta").exists);
    rig.create(json!({"session_id": "a"})).await;
    assert!(!rig.store.recording_meta("a").expect("meta").exists);
    left_over(&rig.store, "a");
    rig.sessions.delete("a").await.expect("deleted");
    assert!(!rig.store.recording_meta("a").expect("meta").exists);
}

#[tokio::test]
async fn a_deleted_session_stops_and_is_gone() {
    let behaviour = Arc::new(Behaviour::default());
    let tunnels = Arc::new(tunnel::MemStore::new());
    let setup = Setup {
        build: Some(faked(&behaviour)),
        tunnels: Some(Arc::<tunnel::MemStore>::clone(&tunnels)),
        ..Setup::default()
    };
    let rig = rig_with(&config(), setup);
    rig.create(json!({"session_id": "a", "auto_start": true}))
        .await;
    rig.create(json!({"session_id": "b"})).await;
    tunnels.put_token("a", tunnel::TokenRecord::default());
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 1);
    rig.sessions.delete("a").await.expect("deleted");
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 0);
    assert!(tunnels.get_token("a").is_none(), "its share ended with it");
    assert!(rig.sessions.definition("a").await.is_none());
    assert!(rig.sessions.definition("b").await.is_some());
}

#[tokio::test]
async fn a_delete_gives_up_a_dial_that_hangs() {
    let behaviour = Arc::new(Behaviour {
        dial: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..Behaviour::default()
    });
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    rig.sessions.start("a").await.expect("an answer");
    eventually("dialing", || behaviour.built.load(Ordering::SeqCst) == 1).await;
    within(rig.sessions.delete("a")).await.expect("deleted");
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 0);
}

/// Time is paused: it moves on only once nothing else is left to do.
#[tokio::test(start_paused = true)]
async fn an_id_is_held_until_its_session_has_stopped() {
    let hanging = Arc::new(Behaviour {
        hang_stop: true,
        ..Behaviour::default()
    });
    let rig = fake_rig(&hanging);
    rig.create(json!({"session_id": "a", "auto_start": true}))
        .await;
    let begun = tokio::time::Instant::now();
    let sessions = rig.sessions.clone();
    let delete = tokio::spawn(async move { sessions.delete("a").await });
    eventually("removed", || rig.sessions.inner.find("a").is_err()).await;
    // Somebody else's delete leaves it to the first.
    assert_eq!(rig.sessions.delete("a").await, Ok(()));
    // A create waits for the stop, which is given up on after a while.
    let made = rig
        .sessions
        .create(object(json!({"session_id": "a"})))
        .await;
    assert!(made.is_ok(), "{made:?}");
    assert!(begun.elapsed() >= Duration::from_secs(10));
    assert_eq!(delete.await.expect("a task"), Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_create_does_not_wait_forever() {
    let rig = rig();
    let held = rig.sessions.inner.reserve("a").await.expect("reserved");
    let begun = tokio::time::Instant::now();
    let refused = rig
        .sessions
        .create(object(json!({"session_id": "a"})))
        .await;
    assert_eq!(
        refused,
        Err(RegistryError::Conflict(
            "session is being deleted: a".into()
        ))
    );
    assert!(begun.elapsed() >= RESERVED_ID_WAIT);
    drop(held);
    rig.sessions
        .create(object(json!({"session_id": "a"})))
        .await
        .expect("free again");
}

#[tokio::test]
async fn of_many_creates_of_one_id_one_succeeds() {
    let rig = rig();
    let creates = (0..20).map(|_| {
        let sessions = rig.sessions.clone();
        tokio::spawn(async move { sessions.create(object(json!({"session_id": "a"}))).await })
    });
    let outcomes = futures_util::future::join_all(creates).await;
    let made = outcomes.iter().filter(|o| matches!(o, Ok(Ok(_)))).count();
    assert_eq!(made, 1);
    let taken = Err(RegistryError::Conflict("session already exists: a".into()));
    let refused = outcomes
        .iter()
        .filter(|o| matches!(o, Ok(r) if *r == taken));
    assert_eq!(refused.count(), 19);
    assert!(lock(&rig.sessions.inner.sessions).reserved.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_ephemeral_session_goes_after_its_last_browser() {
    let setup = Setup {
        clock: Some(crate::hub::new_real_clock()),
        ..Setup::default()
    };
    let rig = rig_with(&config(), setup);
    rig.create(json!({"session_id": "kept"})).await;
    rig.create(json!({"session_id": "a", "ephemeral": true}))
        .await;
    let entry = rig.sessions.inner.find("a").expect("there");
    let there = |id| rig.sessions.inner.find(id).is_ok();
    for id in ["kept", "a"] {
        let request = WebhookRequest {
            session_id: id.to_owned(),
            url: "http://127.0.0.1/".to_owned(),
            ..WebhookRequest::default()
        };
        rig.webhooks.register(request).await.expect("registered");
    }
    let grace = Duration::from_secs_f64(EMPTY_GRACE_S);
    let little = Duration::from_millis(100);

    rig.sessions.inner.browsers_left("kept");
    rig.sessions.inner.browsers_left("a");
    rig.sessions.inner.browsers_left("unknown");
    tokio::time::sleep(grace.checked_sub(little).expect("longer")).await;
    assert!(there("a"), "too soon");
    // It came back and left again: the time starts anew.
    rig.sessions.inner.browsers_left("a");
    tokio::time::sleep(little * 2).await;
    assert!(there("a"), "too soon");
    tokio::time::sleep(grace).await;
    eventually("removed", || !there("a")).await;
    assert!(there("kept"));
    // The server had no part in this, and its webhooks ended all the same.
    eventually("ended", || rig.webhooks.list("a").is_empty()).await;
    assert_eq!(rig.webhooks.list("kept").len(), 1);

    // One that has taken the id since is another session.
    rig.create(json!({"session_id": "a", "ephemeral": true}))
        .await;
    let gone = rig.sessions.inner.delete("a", Some(&entry)).await;
    assert_eq!(gone, Ok(()));
    assert!(there("a"));
}
