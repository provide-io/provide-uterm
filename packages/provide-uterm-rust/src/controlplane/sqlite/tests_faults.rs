// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a failing or malformed database does. The Go port injects these
//! through a wrapped driver; here the schema itself is made to fail.

use super::*;
use crate::controlplane::tests::{approval, commit, resume, session, target};

/// A migrated in-memory engine, after running `script` on its connection.
fn engine_with(script: &str) -> SqliteEngine {
    let engine = SqliteEngine::with_clock(Config::sqlite(":memory:"), || 0.0);
    engine.migrate().unwrap();
    run(&engine, script);
    engine
}

fn run(engine: &SqliteEngine, script: &str) {
    engine
        .shared
        .with(|connection| Ok(connection.execute_batch(script)?))
        .unwrap();
}

fn storage<T>(result: Result<T>) {
    assert!(matches!(
        result.map(drop),
        Err(ControlPlaneError::Storage(_))
    ));
}

#[test]
fn malformed_rows_are_errors_and_not_absences() {
    let engine = engine_with(
        "INSERT INTO cp_sessions VALUES('time','n','pty',NULL,'private','waiting','oops',1.0,NULL);
        INSERT INTO cp_sessions VALUES('state','n','pty',NULL,'private','dozing',1.0,1.0,NULL);
        INSERT INTO cp_sessions VALUES('bytes',x'ff','pty',NULL,'private','waiting',1.0,1.0,NULL);
        INSERT INTO cp_session_tokens VALUES('s1','share','v','oops',NULL,NULL);
        INSERT INTO cp_resume_tokens VALUES('r1','s1','viewer','oops',2.0,0,NULL,NULL);
        INSERT INTO cp_approvals VALUES('a1','s1','ls',NULL,'pending','oops',NULL,NULL);
        INSERT INTO cp_leases VALUES('s1','h','alice','oops',1.0,NULL);
        INSERT INTO cp_graphical_targets(target_id, tenant_id, display_name, protocol, width, height,
            created_at) VALUES('gt-1','acme','c','rfb','wide',480,1.0);",
    );
    let mut tx = engine.begin().unwrap();
    for id in ["time", "state", "bytes"] {
        storage(tx.session_store().get(id));
    }
    storage(tx.token_store().get_session_token("s1", "share"));
    storage(tx.token_store().get_resume_token("r1"));
    storage(tx.approval_store().get_approval("a1"));
    storage(tx.approval_store().list_pending());
    storage(tx.lease_store().get_lease("s1"));
    storage(tx.graphical_target_store().get_graphical_target("gt-1"));
    storage(tx.graphical_target_store().list_graphical_targets());
}

#[test]
fn an_integral_time_reads_as_a_float() {
    let engine = engine_with(
        "DROP TABLE cp_leases;
        CREATE TABLE cp_leases(session_id, hijack_id, owner, lease_expires_at, created_at, deleted_at);
        INSERT INTO cp_leases VALUES('s1', 'h', 'alice', 3, 1, NULL);",
    );
    commit(&engine, |tx| {
        let row = tx.lease_store().get_lease("s1").unwrap().unwrap();
        assert_eq!(row.lease_expires_at.to_bits(), 3.0_f64.to_bits());
    });
}

#[test]
fn a_missing_table_is_an_error_on_every_verb() {
    let engine = engine_with("DROP TABLE cp_graphical_targets; DROP TABLE cp_approvals;");
    let mut tx = engine.begin().unwrap();
    let store = tx.graphical_target_store();
    storage(store.get_graphical_target("gt-1"));
    storage(store.list_graphical_targets());
    storage(store.delete_graphical_target("gt-1"));
    storage(store.put_graphical_target(&target("gt-1")));
    storage(tx.approval_store().list_pending());
    storage(tx.approval_store().put_approval(&approval("a1", 1.0)));
}

#[test]
fn a_failed_operation_frees_the_connection() {
    let engine = engine_with("DROP TABLE cp_audit_head; DROP TABLE cp_approvals;");
    storage(engine.set_audit_head(1, "aa"));
    storage(engine.audit_head());
    // The rows an earlier statement of a failed reap deleted come back.
    commit(&engine, |tx| {
        let mut token = resume("old");
        token.expires_at = 1.0;
        tx.token_store().create_resume_token(&token).unwrap();
    });
    storage(engine.reap(1000.0, 100));
    commit(&engine, |tx| {
        assert!(tx.token_store().get_resume_token("old").unwrap().is_some());
    });
}

#[test]
fn a_failed_begin_frees_the_connection() {
    let engine = engine_with("BEGIN IMMEDIATE");
    storage(engine.begin());
    storage(engine.reap(1000.0, 100));
    run(&engine, "ROLLBACK");
    engine.begin().unwrap().commit().unwrap();
}

#[test]
fn a_failed_commit_rolls_back_and_leaves_the_engine_usable() {
    // The violated constraint is only checked at COMMIT, which SQLite then
    // refuses while leaving the transaction open.
    let engine = engine_with(
        "PRAGMA foreign_keys = ON;
        CREATE TABLE parent(id INTEGER PRIMARY KEY);
        CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER fail AFTER INSERT ON cp_sessions BEGIN INSERT INTO child VALUES(1); END;",
    );
    let mut tx = engine.begin().unwrap();
    tx.session_store().upsert(&session("s1")).unwrap();
    storage(tx.commit());
    assert!(tx.is_closed());
    commit(&engine, |tx| {
        assert_eq!(tx.session_store().get("s1").unwrap(), None);
    });
}

#[test]
fn a_failed_consume_returns_the_error() {
    let engine = engine_with(
        "CREATE TRIGGER fail BEFORE UPDATE ON cp_resume_tokens
        BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    );
    let mut tx = engine.begin().unwrap();
    let store = tx.token_store();
    store.create_resume_token(&resume("r1")).unwrap();
    storage(store.consume_resume_token("r1", 5.0));
    assert!(store.get_resume_token("r1").unwrap().is_some());
}

#[test]
fn a_failed_migration_applies_nothing() {
    // A table in the third migration's way, without the column it indexes.
    let engine = SqliteEngine::with_clock(Config::sqlite(":memory:"), || 0.0);
    run(&engine, "CREATE TABLE cp_graphical_targets(target_id);");
    let error = engine.migrate().unwrap_err();
    assert!(matches!(error, ControlPlaneError::Migration(_)), "{error}");
    engine
        .shared
        .with(|connection| {
            assert!(!connection.table_exists(None, "cp_sessions")?);
            assert!(!connection.table_exists(None, "cp_schema_version")?);
            Ok(())
        })
        .unwrap();
}
