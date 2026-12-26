// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Resume tokens in the control plane.

#![cfg(test)]

use std::sync::Arc;

use provide_uterm::controlplane::{bootstrap, Backend, Config, Engine};
use provide_uterm::hub::{ManualClock, ResumeTokenStore as _, Role};
use provide_uterm::server::ControlPlaneResumeStore;

const WALL: f64 = 1_000_000.0;

/// An engine of each kind, open; the directory keeps the database.
fn engines(directory: &tempfile::TempDir) -> [Arc<dyn Engine>; 2] {
    let database = directory.path().join("plane.sqlite");
    [Backend::Memory, Backend::Sqlite].map(|backend| {
        let engine = bootstrap::new(Config {
            backend,
            database_url: database.display().to_string(),
            ..Config::default()
        });
        engine.open().unwrap();
        engine.migrate().unwrap();
        engine
    })
}

#[tokio::test]
async fn a_token_is_kept_as_it_was_given() {
    let directory = tempfile::tempdir().unwrap();
    for engine in engines(&directory) {
        let clock = Arc::new(ManualClock::new(WALL));
        clock.set_step(0.0);
        let store = ControlPlaneResumeStore::new(Arc::clone(&engine), clock.clone());
        let token = store.create("w", Role::Operator, 10.0, Some("ann")).await;
        let token = token.unwrap();
        assert_eq!(token.len(), 43);
        store.mark_hijack_owner(&token, true).await.unwrap();
        store.mark_hijack_owner("nope", true).await.unwrap();
        assert!(store.get("nope").await.unwrap().is_none());

        // Another server that began later has a monotonic clock of its own.
        let clock = Arc::new(ManualClock::new(WALL + 4.0));
        clock.set_step(0.0);
        clock.set_monotonic(100.0);
        let store = ControlPlaneResumeStore::new(Arc::clone(&engine), clock.clone());
        let session = store.get(&token).await.unwrap().unwrap();
        assert_eq!(session.token, token);
        assert_eq!(session.worker_id, "w");
        assert_eq!(session.role, Role::Operator);
        assert_eq!(session.holder.as_deref(), Some("ann"));
        assert!(session.was_hijack_owner);
        let times = [
            session.created_at,
            session.expires_at,
            session.wall_created_at,
        ];
        assert_eq!(times.map(|at| at.to_string()), ["96", "106", "1000000"]);

        assert_eq!(store.consume(&token).await.unwrap().unwrap(), session);
        assert!(store.consume(&token).await.unwrap().is_none());
        assert!(store.get(&token).await.unwrap().is_none());
        engine.close().unwrap();
    }
}

#[tokio::test]
async fn a_token_that_ran_out_or_was_taken_back_is_none() {
    let directory = tempfile::tempdir().unwrap();
    for engine in engines(&directory) {
        let clock = Arc::new(ManualClock::new(WALL));
        clock.set_step(0.0);
        let store = ControlPlaneResumeStore::new(Arc::clone(&engine), clock.clone());
        let gone = store.create("w", Role::Admin, 10.0, None).await.unwrap();
        store.revoke(&gone).await.unwrap();
        assert!(store.get(&gone).await.unwrap().is_none());
        // Marking it does not bring it back.
        store.mark_hijack_owner(&gone, true).await.unwrap();
        assert!(store.get(&gone).await.unwrap().is_none());

        let token = store.create("w", Role::Admin, 10.0, None).await.unwrap();
        let last = Arc::new(ManualClock::new(WALL + 10.0));
        last.set_step(0.0);
        let last = ControlPlaneResumeStore::new(Arc::clone(&engine), last);
        assert!(last.get(&token).await.unwrap().is_some());
        let late = Arc::new(ManualClock::new(WALL + 10.1));
        late.set_step(0.0);
        let late = ControlPlaneResumeStore::new(Arc::clone(&engine), late);
        assert!(late.get(&token).await.unwrap().is_none());
        assert!(late.consume(&token).await.unwrap().is_none());
        engine.close().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_used_once_by_whoever_is_first() {
    let directory = tempfile::tempdir().unwrap();
    for engine in engines(&directory) {
        let clock = Arc::new(ManualClock::new(WALL));
        let store = Arc::new(ControlPlaneResumeStore::new(Arc::clone(&engine), clock));
        for _ in 0..20 {
            let token = store.create("w", Role::Admin, 100.0, None).await.unwrap();
            let uses = (0..4).map(|_| {
                let (store, token) = (Arc::clone(&store), token.clone());
                tokio::spawn(async move { store.consume(&token).await.unwrap().is_some() })
            });
            let mut good = 0;
            for used in futures_util::future::join_all(uses).await {
                good += usize::from(used.unwrap());
            }
            assert_eq!(good, 1);
        }
        engine.close().unwrap();
    }
}

#[tokio::test]
async fn a_database_that_fails_is_an_error() {
    let directory = tempfile::tempdir().unwrap();
    let [_, engine] = engines(&directory);
    let clock = Arc::new(ManualClock::new(WALL));
    let store = ControlPlaneResumeStore::new(Arc::clone(&engine), clock);
    let raw = rusqlite::Connection::open(directory.path().join("plane.sqlite"));
    let broken = raw.unwrap().execute_batch("DROP TABLE cp_resume_tokens");
    broken.unwrap();
    assert!(store.create("w", Role::Admin, 1.0, None).await.is_err());
    assert!(store.get("t").await.is_err() && store.consume("t").await.is_err());
    assert!(store.revoke("t").await.is_err());
    assert!(store.mark_hijack_owner("t", true).await.is_err());
    engine.close().unwrap();
    assert_eq!(format!("{store:?}"), "ControlPlaneResumeStore { .. }");
}
