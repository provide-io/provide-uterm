// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Connection, migration and durability, from the Go port's suite.

use std::path::{Path, PathBuf};

use super::schema::{LATEST_VERSION, MIGRATIONS};
use super::*;
use crate::controlplane::limits::{MAX_GRAPHICAL_TARGETS, MAX_PENDING_APPROVALS};
use crate::controlplane::tests::{approval, commit, lease, resume, session, target};

/// A temporary directory and a database path in it.
fn scratch() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cp.db");
    (dir, path)
}

fn engine(path: &Path) -> SqliteEngine {
    SqliteEngine::with_clock(Config::sqlite(path.to_str().unwrap()), || 0.0)
}

fn versions(path: &Path) -> Vec<i64> {
    let raw = Connection::open(path).unwrap();
    let mut statement = raw
        .prepare("SELECT version FROM cp_schema_version ORDER BY version")
        .unwrap();
    let rows = statement.query_map([], |row| row.get(0)).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn database_urls_resolve() {
    for (url, path) in [
        (":memory:", ":memory:"),
        ("file::memory:", ":memory:"),
        ("sqlite://:memory:", ":memory:"),
        ("sqlite:///:memory:", ":memory:"),
        ("sqlite://", ":memory:"),
        ("sqlite:", ":memory:"),
        ("/tmp/plain/path.db", "/tmp/plain/path.db"),
        ("relative.db", "relative.db"),
        ("C:/db/cp.db", "C:/db/cp.db"),
        ("sqlite:///tmp/abs/db.sqlite", "/tmp/abs/db.sqlite"),
        ("SQLite:///tmp/db", "/tmp/db"),
        ("sqlite+aiosqlite:///x/y.db", "/x/y.db"),
        ("sqlite:///x/y.db?mode=ro#f", "/x/y.db"),
        ("sqlite:///C:/Users/cp.db", "C:/Users/cp.db"),
        ("sqlite:///C:", "C:"),
        ("sqlite://C:/Users/cp.db", "C:/Users/cp.db"),
        ("sqlite:///a%20b/%C3%A9.db", "/a b/\u{e9}.db"),
        // An escape is decoded once, and an incomplete one is left alone.
        ("sqlite:///%25zz", "/%zz"),
        ("sqlite:///%2541", "/%41"),
        ("sqlite:///%4", "/%4"),
        ("sqlite:///%zz", "/%zz"),
    ] {
        assert_eq!(resolve_database_path(url).unwrap(), path, "{url}");
    }
    for url in ["sqlite://host/cp.db", "sqlite://cp.db", "sqlite:///%ff"] {
        let error = resolve_database_path(url).unwrap_err();
        assert!(matches!(error, ControlPlaneError::Connection(_)), "{url}");
    }
}

/// Another database's URL is a mistake, not a file: taken as a path it made
/// directories named after its password, and an empty database in them.
#[test]
fn the_url_of_another_database_is_refused() {
    for url in [
        "postgres://user:hunter2@host/db", // pragma: allowlist secret
        "postgresql+asyncpg://user:hunter2@host/db", // pragma: allowlist secret
        "MYSQL://hunter2",
        "file:///hunter2.db",
        "sqlite3:///hunter2.db",
        " sqlite:///hunter2.db",
        "://hunter2",
    ] {
        let error = resolve_database_path(url).unwrap_err();
        assert!(matches!(error, ControlPlaneError::Connection(_)), "{url}");
        let said = format!("{error} {error:?}");
        assert!(said.contains("sqlite:///path/to/db"), "{said}");
        assert!(!said.contains("hunter2"), "{said}");
    }
    // A drive is no scheme, and a path may have anything in it.
    for path in ["C://db/cp.db", "/srv/a://b.db", "dir/a://b.db", "a:b.db"] {
        assert_eq!(resolve_database_path(path).unwrap(), path);
    }
}

#[test]
fn opening_creates_the_parent_directories() {
    let (dir, _) = scratch();
    let path = dir.path().join("nested/deep/cp.db");
    let engine = engine(&path);
    engine.close().unwrap();
    engine.open().unwrap();
    engine.open().unwrap();
    engine.migrate().unwrap();
    engine.close().unwrap();
    engine.close().unwrap();
    assert!(path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        // Mode 0755 less whatever the umask takes away.
        assert_eq!(mode(path.parent().unwrap()) & !0o755, 0);
        assert_eq!(mode(&path) & !0o644, 0);
    }
}

#[test]
fn an_unusable_path_is_a_connection_error() {
    let (dir, path) = scratch();
    std::fs::write(&path, b"").unwrap();
    for bad in [dir.path().to_path_buf(), path.join("sub/cp.db")] {
        let engine = engine(&bad);
        let connection = |result: Result<()>| {
            assert!(matches!(result, Err(ControlPlaneError::Connection(_))));
        };
        connection(engine.open());
        connection(engine.begin().map(drop));
        connection(engine.audit_head().map(drop));
        connection(engine.set_audit_head(1, "aa"));
        // Migrating reports the same failure as a migration error.
        let error = engine.migrate().unwrap_err();
        assert!(matches!(error, ControlPlaneError::Migration(_)));
        engine.close().unwrap();
    }
}

#[test]
fn a_file_that_is_not_a_database_is_refused() {
    let (_dir, path) = scratch();
    std::fs::write(&path, b"not a sqlite database, but long enough to look at").unwrap();
    let error = engine(&path).migrate().unwrap_err();
    assert!(matches!(error, ControlPlaneError::Migration(_)), "{error}");
}

#[test]
fn the_connection_settings_apply() {
    let (_dir, path) = scratch();
    let engine = engine(&path);
    engine
        .shared
        .with(|connection| {
            let mode: String = connection
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
            let timeout: i64 = connection
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
                .unwrap();
            assert_eq!(timeout, 5000);
            let trusted: i64 = connection
                .query_row("PRAGMA trusted_schema", [], |row| row.get(0))
                .unwrap();
            assert_eq!(trusted, 0);
            // More than a value may hold.
            let huge = connection.query_row("SELECT zeroblob(20000000)", [], |_| Ok(()));
            assert!(huge.is_err());
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_database_in_memory_works_and_dies_with_its_connection() {
    let engine = SqliteEngine::new(Config::sqlite(""));
    engine.migrate().unwrap();
    commit(&engine, |tx| {
        tx.session_store().upsert(&session("s1")).unwrap();
    });
    commit(&engine, |tx| {
        assert!(tx.session_store().get("s1").unwrap().is_some());
    });
    engine.close().unwrap();
    let mut tx = engine.begin().unwrap();
    assert!(tx.session_store().get("s1").is_err());
}

#[test]
fn migrating_builds_the_schema_once() {
    let (_dir, path) = scratch();
    let engine = engine(&path);
    engine.migrate().unwrap();
    engine.migrate().unwrap();
    assert_eq!(versions(&path), [1, 2, 3, 4, 5]);
    assert_eq!(MIGRATIONS.last().unwrap().0, LATEST_VERSION);
    let raw = Connection::open(&path).unwrap();
    for table in [
        "cp_schema_version",
        "cp_sessions",
        "cp_session_tokens",
        "cp_resume_tokens",
        "cp_approvals",
        "cp_leases",
        "cp_audit_head",
        "cp_graphical_targets",
        "cp_ssh_keys",
    ] {
        assert!(raw.table_exists(None, table).unwrap(), "{table}");
    }
}

#[test]
fn an_older_schema_is_brought_forward() {
    let (_dir, path) = scratch();
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(
        "CREATE TABLE cp_schema_version (version INTEGER PRIMARY KEY, applied_at REAL NOT NULL);
        INSERT INTO cp_schema_version(version, applied_at) VALUES(1, 0.0);",
    )
    .unwrap();
    drop(raw);
    let engine = engine(&path);
    engine.migrate().unwrap();
    engine.set_audit_head(5, "ff").unwrap();
    assert_eq!(engine.audit_head().unwrap().unwrap().seq, 5);
    assert_eq!(versions(&path), [1, 2, 3, 4, 5]);
    // Version 1 was recorded as applied, so it was not applied again.
    let raw = Connection::open(&path).unwrap();
    assert!(!raw.table_exists(None, "cp_sessions").unwrap());
}

#[test]
fn a_newer_schema_is_refused() {
    let (_dir, path) = scratch();
    engine(&path).migrate().unwrap();
    let raw = Connection::open(&path).unwrap();
    raw.execute(
        "INSERT INTO cp_schema_version(version, applied_at) VALUES(6, 0.0)",
        [],
    )
    .unwrap();
    let engine = engine(&path);
    for result in [engine.open(), engine.migrate(), engine.begin().map(drop)] {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("version 6 is newer"), "{error}");
    }
}

#[test]
fn records_survive_a_reopen() {
    let (_dir, path) = scratch();
    let first = engine(&path);
    first.migrate().unwrap();
    first.set_audit_head(7, "deadbeef").unwrap();
    commit(&first, |tx| {
        tx.token_store().create_resume_token(&resume("r1")).unwrap();
        let targets = tx.graphical_target_store();
        targets.put_graphical_target(&target("gt-1")).unwrap();
    });
    first.close().unwrap();

    let second = engine(&path);
    second.migrate().unwrap();
    second.set_audit_head(3, "zz").unwrap();
    let head = second.audit_head().unwrap().unwrap();
    assert_eq!((head.seq, head.record_hash.as_str()), (7, "deadbeef"));
    commit(&second, |tx| {
        let token = tx.token_store().get_resume_token("r1").unwrap();
        assert_eq!(token, Some(resume("r1")));
        let targets = tx.graphical_target_store();
        let read = targets.get_graphical_target("gt-1").unwrap();
        assert_eq!(read, Some(target("gt-1")));
    });
}

#[test]
fn clearing_a_lease_keeps_a_dated_row() {
    let (_dir, path) = scratch();
    let engine = SqliteEngine::with_clock(Config::sqlite(path.to_str().unwrap()), || 77.0);
    engine.migrate().unwrap();
    commit(&engine, |tx| {
        tx.lease_store().put_lease(&lease("s1", "alice")).unwrap();
        tx.lease_store().clear_lease("s1").unwrap();
    });
    let raw = Connection::open(&path).unwrap();
    let at: f64 = raw
        .query_row("SELECT deleted_at FROM cp_leases", [], |row| row.get(0))
        .unwrap();
    assert_eq!(at.to_bits(), 77.0_f64.to_bits());
}

#[test]
fn reaping_truncates_the_log() {
    let (_dir, path) = scratch();
    let engine = engine(&path);
    engine.migrate().unwrap();
    commit(&engine, |tx| {
        tx.session_store().upsert(&session("s1")).unwrap();
    });
    let log = PathBuf::from(format!("{}-wal", path.display()));
    assert!(log.metadata().unwrap().len() > 0);
    assert_eq!(engine.reap(1000.0, 100).unwrap(), 0);
    assert_eq!(log.metadata().unwrap().len(), 0);
}

#[test]
fn full_tables_are_refused() {
    let (_dir, path) = scratch();
    let engine = engine(&path);
    engine.migrate().unwrap();
    let raw = Connection::open(&path).unwrap();
    // Counted from zero, so each table is filled exactly.
    raw.execute(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < ?)
        INSERT INTO cp_graphical_targets(
            target_id, tenant_id, display_name, protocol, width, height, created_at)
        SELECT 'gt-' || i, 'acme', '', 'memory', 1, 1, 0.0 FROM n",
        [MAX_GRAPHICAL_TARGETS],
    )
    .unwrap();
    raw.execute(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < ?)
        INSERT INTO cp_approvals(approval_id, session_id, command, state, created_at)
        SELECT 'a-' || i, 's', 'ls', 'pending', 0.0 FROM n",
        [MAX_PENDING_APPROVALS],
    )
    .unwrap();
    let limited = |result: Result<()>| {
        assert!(matches!(result, Err(ControlPlaneError::Limit { .. })));
    };
    commit(&engine, |tx| {
        let store = tx.graphical_target_store();
        let full = usize::try_from(MAX_GRAPHICAL_TARGETS).unwrap();
        assert_eq!(store.list_graphical_targets().unwrap().len(), full);
        store.put_graphical_target(&target("gt-0")).unwrap();
        limited(store.put_graphical_target(&target("more")));
        let store = tx.approval_store();
        assert_eq!(store.list_pending().unwrap().len(), full);
        store.put_approval(&approval("a-0", 1.0)).unwrap();
        limited(store.put_approval(&approval("more", 1.0)));
    });
    // Another writer is not held to the limit; reading what it left is.
    raw.execute(
        "INSERT INTO cp_approvals(approval_id, session_id, command, state, created_at)
        VALUES('beyond', 's', 'ls', 'pending', 0.0)",
        [],
    )
    .unwrap();
    commit(&engine, |tx| {
        limited(tx.approval_store().list_pending().map(drop));
    });
}

#[test]
fn a_second_transaction_waits_and_then_gives_up() {
    let engine = SqliteEngine::build(
        Config::sqlite(":memory:"),
        Box::new(|| 0.0),
        Duration::from_millis(20),
    );
    engine.migrate().unwrap();
    let tx = engine.begin().unwrap();
    let busy = |result: Result<()>| assert!(matches!(result, Err(ControlPlaneError::Busy)));
    busy(engine.begin().map(drop));
    busy(engine.audit_head().map(drop));
    busy(engine.close());
    drop(tx);
    engine.begin().unwrap().rollback().unwrap();
}

/// It holds leases and keys, whatever the umask lets others do.
#[cfg(unix)]
#[test]
fn the_database_is_for_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt as _;

    let (dir, path) = scratch();
    let files = || {
        let modes = std::fs::read_dir(dir.path()).unwrap().map(|entry| {
            let entry = entry.unwrap();
            let mode = entry.metadata().unwrap().permissions().mode() & 0o777;
            (entry.file_name().into_string().unwrap(), mode)
        });
        modes.collect::<std::collections::BTreeMap<_, _>>()
    };
    let private = ["cp.db", "cp.db-shm", "cp.db-wal"].map(|name| (name.to_owned(), 0o600));
    let new = engine(&path);
    new.migrate().unwrap();
    assert_eq!(files(), private.clone().into());
    // One of before is put right, with what a server that died left beside it.
    for (name, _) in &private {
        let loose = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(dir.path().join(name), loose).unwrap();
    }
    let next = engine(&path);
    next.migrate().unwrap();
    assert_eq!(files(), private.into());
    assert_eq!(versions(&path).last(), Some(&LATEST_VERSION));
}
