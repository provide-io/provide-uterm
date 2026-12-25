// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Snapshot isolation and optimistic concurrency, from the Go port's suite.

use super::*;
use crate::controlplane::tests::{commit, lease, session, target};

fn engine() -> MemoryEngine {
    MemoryEngine::new(Config::default())
}

#[test]
fn a_lease_race_has_one_winner() {
    let engine = engine();
    let mut first = engine.begin().unwrap();
    let mut second = engine.begin().unwrap();
    first
        .lease_store()
        .put_lease(&lease("s1", "alice"))
        .unwrap();
    second.lease_store().put_lease(&lease("s1", "bob")).unwrap();
    first.commit().unwrap();
    let error = second.commit().unwrap_err();
    assert!(error.is_conflict());
    assert!(second.is_closed());
    // Once closed by the conflict, committing again is a no-op.
    second.commit().unwrap();
    commit(&engine, |tx| {
        let held = tx.lease_store().get_lease("s1").unwrap();
        assert_eq!(held, Some(lease("s1", "alice")));
    });
}

#[test]
fn a_concurrent_delete_conflicts_with_a_write() {
    let engine = engine();
    commit(&engine, |tx| {
        let store = tx.graphical_target_store();
        store.put_graphical_target(&target("gt")).unwrap();
    });
    let mut writer = engine.begin().unwrap();
    let mut deleter = engine.begin().unwrap();
    let mut changed = target("gt");
    changed.display_name = "changed".to_owned();
    let store = writer.graphical_target_store();
    store.put_graphical_target(&changed).unwrap();
    let store = deleter.graphical_target_store();
    assert!(store.delete_graphical_target("gt").unwrap());
    deleter.commit().unwrap();
    assert!(writer.commit().unwrap_err().is_conflict());
}

#[test]
fn a_conflict_applies_nothing() {
    let engine = engine();
    let mut loser = engine.begin().unwrap();
    loser.session_store().upsert(&session("extra")).unwrap();
    loser.lease_store().put_lease(&lease("s1", "bob")).unwrap();
    commit(&engine, |tx| {
        tx.lease_store().put_lease(&lease("s1", "alice")).unwrap();
    });
    assert!(loser.commit().is_err());
    commit(&engine, |tx| {
        assert_eq!(tx.session_store().get("extra").unwrap(), None);
    });
}

#[test]
fn transactions_on_different_rows_both_land() {
    let engine = engine();
    let mut first = engine.begin().unwrap();
    let mut second = engine.begin().unwrap();
    first
        .lease_store()
        .put_lease(&lease("s1", "alice"))
        .unwrap();
    second.lease_store().put_lease(&lease("s2", "bob")).unwrap();
    first.commit().unwrap();
    second.commit().unwrap();
    commit(&engine, |tx| {
        assert!(tx.lease_store().get_lease("s1").unwrap().is_some());
        assert!(tx.lease_store().get_lease("s2").unwrap().is_some());
    });
}

#[test]
fn a_snapshot_does_not_see_later_commits() {
    let engine = engine();
    let mut reader = engine.begin().unwrap();
    commit(&engine, |tx| {
        tx.session_store().upsert(&session("later")).unwrap();
    });
    assert_eq!(reader.session_store().get("later").unwrap(), None);
    // Nor does rolling the reader back undo them.
    reader.rollback().unwrap();
    commit(&engine, |tx| {
        assert!(tx.session_store().get("later").unwrap().is_some());
    });
}

#[test]
fn a_rewrite_of_the_same_value_is_not_a_change() {
    let engine = engine();
    commit(&engine, |tx| {
        tx.session_store().upsert(&session("s1")).unwrap();
    });
    let mut idle = engine.begin().unwrap();
    idle.session_store().upsert(&session("s1")).unwrap();
    commit(&engine, |tx| {
        tx.session_store().mark_deleted("s1", 5.0).unwrap();
    });
    idle.commit().unwrap();
    commit(&engine, |tx| {
        let row = tx.session_store().get("s1").unwrap().unwrap();
        assert_eq!(row.deleted_at, Some(5.0));
    });
}

#[test]
fn a_deleted_row_leaves_the_root() {
    let engine = engine();
    commit(&engine, |tx| {
        tx.lease_store().put_lease(&lease("s1", "alice")).unwrap();
    });
    commit(&engine, |tx| tx.lease_store().clear_lease("s1").unwrap());
    assert!(engine.shared.root().leases.is_empty());
}
