// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Configuration, records, and the store behaviour both backends share. The
//! store tests are the Go port's memory and `SQLite` suites, run against each.

use std::sync::Arc;

use super::limits::{MAX_GRAPHICAL_TARGETS, MAX_ID_BYTES, MAX_PENDING_APPROVALS};
use super::*;

const NOW: f64 = 1000.0;
const RETENTION: u32 = 100;
const CUTOFF: f64 = 900.0;
const FAR: f64 = NOW + 10_000.0;

pub(super) fn session(id: &str) -> SessionRecord {
    SessionRecord {
        session_id: id.to_owned(),
        display_name: "Session One".to_owned(),
        connector_type: "shell".to_owned(),
        owner: Some("alice".to_owned()),
        visibility: Visibility::Private,
        lifecycle_state: LifecycleState::Waiting,
        created_at: 1.0,
        updated_at: 2.0,
        deleted_at: None,
    }
}

pub(super) fn session_token(session_id: &str, kind: &str) -> SessionTokenRecord {
    SessionTokenRecord {
        session_id: session_id.to_owned(),
        token_kind: kind.to_owned(),
        token_value: format!("value-{session_id}"),
        created_at: 1.0,
        expires_at: Some(2.0),
        revoked_at: None,
    }
}

pub(super) fn resume(value: &str) -> ResumeTokenRecord {
    ResumeTokenRecord {
        token_value: value.to_owned(),
        session_id: "s1".to_owned(),
        role: "viewer".to_owned(),
        created_at: 1.0,
        expires_at: FAR,
        was_hijack_owner: true,
        revoked_at: None,
        holder: None,
    }
}

pub(super) fn approval(id: &str, created_at: f64) -> ApprovalRecord {
    ApprovalRecord {
        approval_id: id.to_owned(),
        session_id: "s1".to_owned(),
        command: "rm -rf /tmp/demo".to_owned(),
        requested_by: Some("alice".to_owned()),
        state: ApprovalState::Pending,
        created_at,
        resolved_at: None,
        resolved_by: None,
    }
}

pub(super) fn lease(session_id: &str, owner: &str) -> LeaseRecord {
    LeaseRecord {
        session_id: session_id.to_owned(),
        hijack_id: format!("h-{owner}"),
        owner: owner.to_owned(),
        lease_expires_at: FAR,
        created_at: 1.0,
        deleted_at: None,
    }
}

pub(super) fn target(id: &str) -> GraphicalTargetRecord {
    GraphicalTargetRecord {
        target_id: id.to_owned(),
        tenant_id: "acme".to_owned(),
        display_name: "console".to_owned(),
        protocol: "rfb".to_owned(),
        endpoint: Some("host:5900".to_owned()),
        secret: None,
        width: 640,
        height: 480,
        is_system: true,
        is_static: false,
        ca_secret_ref: Some("env:CA".to_owned()),
        client_cert_secret_ref: None,
        client_key_secret_ref: None,
        config: r#"{"vm_name":"vm-1"}"#.to_owned(),
        created_by: Some("alice".to_owned()),
        created_at: 100.0,
        updated_by: None,
        updated_at: None,
    }
}

/// Runs `test` against a fresh engine of each backend.
pub(super) fn each_engine(test: impl Fn(&dyn Engine)) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cp.db").to_str().unwrap().to_owned();
    for config in [Config::default(), Config::sqlite(path)] {
        let engine = bootstrap::new(config);
        engine.migrate().unwrap();
        test(engine.as_ref());
        engine.close().unwrap();
    }
}

/// Runs `work` in a committed transaction.
pub(super) fn commit<T>(engine: &dyn Engine, work: impl FnOnce(&mut dyn Transaction) -> T) -> T {
    let mut tx = engine.begin().unwrap();
    let value = work(tx.as_mut());
    tx.commit().unwrap();
    value
}

// Configuration.

#[test]
fn defaults_match_the_reference() {
    let config = Config::default();
    assert_eq!(config.backend, Backend::Memory);
    assert_eq!(config.database_url, ":memory:");
    let capabilities = EngineCapabilities::default();
    assert!(capabilities.supports_transactions);
    assert!(capabilities.supports_migrations);
    assert!(capabilities.supports_retries);
}

#[test]
fn normalizing_fills_only_an_empty_url() {
    let blank = Config {
        database_url: String::new(),
        ..Config::default()
    };
    assert_eq!(blank.normalized(), Config::default());
    let custom = Config {
        capabilities: EngineCapabilities {
            supports_retries: false,
            ..EngineCapabilities::default()
        },
        ..Config::sqlite("/tmp/x.db")
    };
    assert_eq!(custom.clone().normalized(), custom);
}

#[test]
fn backend_names_parse_or_are_refused() {
    assert_eq!("".parse::<Backend>().unwrap(), Backend::Memory);
    for backend in [Backend::Memory, Backend::Sqlite] {
        assert_eq!(backend.to_string().parse::<Backend>().unwrap(), backend);
    }
    let error = "redis".parse::<Backend>().unwrap_err();
    assert!(matches!(error, ControlPlaneError::Configuration(_)));
    assert_eq!(
        error.to_string(),
        "unsupported control-plane backend: redis"
    );
}

#[test]
fn only_a_conflict_is_a_conflict() {
    assert!(ControlPlaneError::Conflict("boom".to_owned()).is_conflict());
    assert!(!ControlPlaneError::Configuration("bad".to_owned()).is_conflict());
    assert!(!ControlPlaneError::Capability("c".to_owned()).is_conflict());
    assert!(!ControlPlaneError::Busy.is_conflict());
}

#[test]
fn bootstrap_builds_the_configured_backend() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cp.db");
    let url = path.to_str().unwrap();
    let memory = bootstrap::new(Config {
        backend: Backend::Memory,
        ..Config::sqlite(url)
    });
    memory.migrate().unwrap();
    assert!(!path.exists());
    bootstrap::new(Config::sqlite(url)).migrate().unwrap();
    assert!(path.exists());
}

// Records.

#[test]
fn text_enums_round_trip() {
    for text in ["public", "operator", "private"] {
        assert_eq!(Visibility::parse(text).unwrap().as_str(), text);
    }
    for text in ["waiting", "running", "stopped", "error", "deleted"] {
        assert_eq!(LifecycleState::parse(text).unwrap().as_str(), text);
    }
    for text in ["pending", "approved", "rejected"] {
        assert_eq!(ApprovalState::parse(text).unwrap().as_str(), text);
    }
    assert_eq!(Visibility::parse("Public"), None);
}

#[test]
fn debug_output_hides_secrets() {
    const SECRET: &str = "hunter2-hunter2";
    let mut token = session_token("s1", "share");
    token.token_value = SECRET.to_owned();
    let mut pending = approval("a1", 1.0);
    pending.command = format!("mysql -p{SECRET}");
    let mut console = target("gt-1");
    console.secret = Some(SECRET.to_owned());
    console.config = format!(r#"{{"k":"{SECRET}"}}"#);
    for shown in [
        format!("{token:?}"),
        format!("{:?}", resume(SECRET)),
        format!("{pending:?}"),
        format!("{console:?}"),
    ] {
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("<redacted"), "{shown}");
    }
}

#[test]
fn out_of_bounds_records_are_refused_by_both_backends() {
    let long = "x".repeat(MAX_ID_BYTES + 1);
    each_engine(|engine| {
        let mut tx = engine.begin().unwrap();
        let refused = |label: &str, result: Result<()>| {
            assert!(
                matches!(result, Err(ControlPlaneError::Invalid { .. })),
                "{label}: {result:?}"
            );
        };
        let sessions = tx.session_store();
        refused("empty id", sessions.upsert(&session("")));
        refused("long id", sessions.upsert(&session(&long)));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let record = SessionRecord {
                deleted_at: Some(bad),
                ..session("s1")
            };
            refused("bad time", sessions.upsert(&record));
            refused("bad mark", sessions.mark_deleted("s1", bad));
        }
        let tokens = tx.token_store();
        refused("no kind", tokens.put_session_token(&session_token("s", "")));
        refused("no token", tokens.create_resume_token(&resume("")));
        refused("bad revoke", tokens.revoke_resume_token("r", f64::NAN));
        assert!(tokens.consume_resume_token("r", f64::NAN).is_err());
        refused(
            "no id",
            tx.approval_store().put_approval(&approval("", 1.0)),
        );
        refused("no lease id", tx.lease_store().put_lease(&lease("", "a")));
        refused(
            "no target id",
            tx.graphical_target_store()
                .put_graphical_target(&target("")),
        );
        drop(tx);
        refused("negative seq", engine.set_audit_head(-1, "aa"));
        refused("bad now", engine.reap(f64::NAN, 1).map(drop));
    });
}

// Stores.

#[test]
fn sessions_round_trip_and_mark_deleted() {
    each_engine(|engine| {
        assert_eq!(engine.capabilities(), EngineCapabilities::default());
        commit(engine, |tx| {
            let store = tx.session_store();
            store.mark_deleted("missing", 5.0).unwrap();
            assert_eq!(store.get("missing").unwrap(), None);
            store.upsert(&session("s1")).unwrap();
        });
        let deleted = commit(engine, |tx| {
            let store = tx.session_store();
            assert_eq!(store.get("s1").unwrap(), Some(session("s1")));
            store.mark_deleted("s1", 9.0).unwrap();
            store.get("s1").unwrap().unwrap()
        });
        let expected = SessionRecord {
            lifecycle_state: LifecycleState::Deleted,
            deleted_at: Some(9.0),
            updated_at: 9.0,
            ..session("s1")
        };
        assert_eq!(deleted, expected);
    });
}

#[test]
fn tokens_round_trip_and_revoke() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let store = tx.token_store();
            store
                .put_session_token(&session_token("s1", "share"))
                .unwrap();
            store.create_resume_token(&resume("r1")).unwrap();
            store.revoke_resume_token("missing", 3.0).unwrap();
        });
        commit(engine, |tx| {
            let store = tx.token_store();
            assert_eq!(
                store.get_session_token("s1", "share").unwrap(),
                Some(session_token("s1", "share"))
            );
            assert_eq!(store.get_session_token("s1", "control").unwrap(), None);
            assert_eq!(store.get_resume_token("missing").unwrap(), None);
            assert_eq!(store.get_resume_token("r1").unwrap(), Some(resume("r1")));
            store.revoke_resume_token("r1", 3.0).unwrap();
        });
        commit(engine, |tx| {
            assert_eq!(tx.token_store().get_resume_token("r1").unwrap(), None);
        });
    });
}

#[test]
fn a_resume_token_is_consumed_once() {
    each_engine(|engine| {
        let consume = |value: &str| {
            commit(engine, |tx| {
                tx.token_store().consume_resume_token(value, 2.0).unwrap()
            })
        };
        assert_eq!(consume("missing"), None);
        commit(engine, |tx| {
            tx.token_store().create_resume_token(&resume("r1")).unwrap();
        });
        assert_eq!(consume("r1"), Some(resume("r1")));
        assert_eq!(consume("r1"), None);
    });
}

#[test]
fn sql_in_a_value_is_data() {
    let cases = [
        (
            "s1'; DROP TABLE cp_resume_tokens; --",
            "share",
            "tok'; DROP TABLE cp_session_tokens; --",
        ),
        (r#"s2" OR "1"="1"#, "control", r#"tok" OR "1"="1"#),
        ("semi;colon", "share", "value with -- comment"),
        ("nul\0inside", "share", "tok\0en"),
    ];
    each_engine(|engine| {
        for (session_id, kind, value) in cases {
            let token = SessionTokenRecord {
                token_value: value.to_owned(),
                ..session_token(session_id, kind)
            };
            let resume = ResumeTokenRecord {
                session_id: session_id.to_owned(),
                ..resume(&format!("resume::{value}"))
            };
            commit(engine, |tx| {
                let store = tx.token_store();
                store.put_session_token(&token).unwrap();
                store.create_resume_token(&resume).unwrap();
            });
            commit(engine, |tx| {
                let store = tx.token_store();
                let read = store.get_session_token(session_id, kind).unwrap();
                assert_eq!(read, Some(token));
                let read = store.get_resume_token(&resume.token_value).unwrap();
                assert_eq!(read, Some(resume));
            });
        }
    });
}

#[test]
fn pending_approvals_come_in_order() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let store = tx.approval_store();
            for (id, at) in [
                ("c", 30.0),
                ("a", 10.0),
                ("b-second", 20.0),
                ("b-first", 20.0),
            ] {
                store.put_approval(&approval(id, at)).unwrap();
            }
            let resolved = ApprovalRecord {
                state: ApprovalState::Approved,
                resolved_at: Some(6.0),
                resolved_by: Some("carol".to_owned()),
                ..approval("z", 5.0)
            };
            store.put_approval(&resolved).unwrap();
            assert_eq!(store.get_approval("z").unwrap(), Some(resolved));
            assert_eq!(store.get_approval("missing").unwrap(), None);
        });
        let ids: Vec<String> = commit(engine, |tx| tx.approval_store().list_pending().unwrap())
            .into_iter()
            .map(|row| row.approval_id)
            .collect();
        assert_eq!(ids, ["a", "b-first", "b-second", "c"]);
    });
}

#[test]
fn leases_round_trip_and_clear() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let store = tx.lease_store();
            store.clear_lease("missing").unwrap();
            store.put_lease(&lease("s1", "alice")).unwrap();
            let soft_deleted = LeaseRecord {
                deleted_at: Some(1.0),
                ..lease("s2", "bob")
            };
            store.put_lease(&soft_deleted).unwrap();
        });
        commit(engine, |tx| {
            let store = tx.lease_store();
            assert_eq!(store.get_lease("s1").unwrap(), Some(lease("s1", "alice")));
            assert_eq!(store.get_lease("s2").unwrap(), None);
            store.clear_lease("s1").unwrap();
        });
        commit(engine, |tx| {
            assert_eq!(tx.lease_store().get_lease("s1").unwrap(), None);
        });
    });
}

#[test]
fn graphical_targets_round_trip_list_and_delete() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let store = tx.graphical_target_store();
            assert_eq!(store.list_graphical_targets().unwrap(), []);
            for id in ["gt-c", "gt-a", "gt-b"] {
                store.put_graphical_target(&target(id)).unwrap();
            }
        });
        let renamed = GraphicalTargetRecord {
            display_name: "renamed".to_owned(),
            updated_at: Some(200.0),
            updated_by: Some("ops".to_owned()),
            ..target("gt-a")
        };
        commit(engine, |tx| {
            let store = tx.graphical_target_store();
            assert_eq!(store.get_graphical_target("missing").unwrap(), None);
            let read = store.get_graphical_target("gt-a").unwrap();
            assert_eq!(read, Some(target("gt-a")));
            store.put_graphical_target(&renamed).unwrap();
        });
        commit(engine, |tx| {
            let store = tx.graphical_target_store();
            let rows = store.list_graphical_targets().unwrap();
            assert_eq!(rows, [renamed.clone(), target("gt-b"), target("gt-c")]);
            assert!(store.delete_graphical_target("gt-a").unwrap());
            assert!(!store.delete_graphical_target("gt-a").unwrap());
        });
    });
}

#[test]
fn an_empty_target_config_is_stored_as_an_object() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let store = tx.graphical_target_store();
            let blank = GraphicalTargetRecord {
                config: String::new(),
                ..target("gt-1")
            };
            store.put_graphical_target(&blank).unwrap();
            let read = store.get_graphical_target("gt-1").unwrap().unwrap();
            assert_eq!(read.config, "{}");
        });
    });
}

#[test]
fn listed_tables_are_bounded() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let store = tx.approval_store();
            for index in 0..MAX_PENDING_APPROVALS / 100 {
                let settled = ApprovalRecord {
                    state: ApprovalState::Rejected,
                    ..approval(&format!("settled-{index}"), 1.0)
                };
                store.put_approval(&settled).unwrap();
            }
            assert_eq!(store.list_pending().unwrap(), []);
        });
    });
    // Filling a table through SQLite one put at a time is slow; its limit is
    // covered in `sqlite::tests`.
    let engine = memory::MemoryEngine::new(Config::default());
    let mut tx = engine.begin().unwrap();
    let store = tx.graphical_target_store();
    for index in 0..MAX_GRAPHICAL_TARGETS {
        store
            .put_graphical_target(&target(&index.to_string()))
            .unwrap();
    }
    // A full table still takes a replacement.
    store.put_graphical_target(&target("0")).unwrap();
    let error = store.put_graphical_target(&target("more")).unwrap_err();
    assert!(matches!(error, ControlPlaneError::Limit { .. }), "{error}");
}

// Transactions.

#[test]
fn a_rollback_or_a_drop_discards_and_a_commit_persists() {
    each_engine(|engine| {
        let mut tx = engine.begin().unwrap();
        tx.session_store().upsert(&session("rolled-back")).unwrap();
        tx.rollback().unwrap();
        let mut tx = engine.begin().unwrap();
        tx.session_store().upsert(&session("dropped")).unwrap();
        drop(tx);
        commit(engine, |tx| {
            tx.session_store().upsert(&session("kept")).unwrap();
        });
        commit(engine, |tx| {
            let store = tx.session_store();
            assert_eq!(store.get("rolled-back").unwrap(), None);
            assert_eq!(store.get("dropped").unwrap(), None);
            assert_eq!(store.get("kept").unwrap(), Some(session("kept")));
        });
    });
}

#[test]
fn closing_twice_is_a_no_op_and_a_closed_transaction_is_unusable() {
    each_engine(|engine| {
        for commit in [true, false] {
            let mut tx = engine.begin().unwrap();
            assert!(!tx.is_closed());
            for _ in 0..2 {
                if commit { tx.commit() } else { tx.rollback() }.unwrap();
                assert!(tx.is_closed());
            }
            let closed = |result: Result<()>| {
                assert!(matches!(result, Err(ControlPlaneError::Closed)));
            };
            closed(tx.session_store().upsert(&session("s1")));
            closed(tx.session_store().get("s1").map(drop));
            closed(tx.token_store().get_resume_token("r").map(drop));
            closed(tx.lease_store().clear_lease("s1"));
            closed(tx.approval_store().list_pending().map(drop));
            let targets = tx.graphical_target_store();
            closed(targets.list_graphical_targets().map(drop));
            closed(targets.delete_graphical_target("gt").map(drop));
        }
    });
}

#[test]
fn concurrent_transactions_all_land() {
    each_engine(|engine| {
        std::thread::scope(|scope| {
            for index in 0..5 {
                scope.spawn(move || {
                    commit(engine, |tx| {
                        let token = resume(&format!("resume-{index}"));
                        tx.token_store().create_resume_token(&token).unwrap();
                    });
                });
            }
        });
        commit(engine, |tx| {
            for index in 0..5 {
                let value = format!("resume-{index}");
                assert!(tx.token_store().get_resume_token(&value).unwrap().is_some());
            }
        });
    });
}

// The engine.

#[test]
fn reaping_drops_what_is_strictly_older_than_the_cutoff() {
    each_engine(|engine| {
        commit(engine, |tx| {
            let tokens = tx.token_store();
            for (value, expires_at, revoked_at) in [
                ("rev-old", FAR, Some(CUTOFF - 1.0)),
                ("exp-old", CUTOFF - 1.0, None),
                ("valid", FAR, None),
                ("rev-at-cutoff", FAR, Some(CUTOFF)),
            ] {
                let token = ResumeTokenRecord {
                    expires_at,
                    revoked_at,
                    holder: None,
                    ..resume(value)
                };
                tokens.create_resume_token(&token).unwrap();
            }
            for (id, expires_at, revoked_at) in [
                ("s-exp", Some(CUTOFF - 1.0), None),
                ("s-rev", None, Some(CUTOFF - 1.0)),
                ("s-live", None, None),
            ] {
                let token = SessionTokenRecord {
                    expires_at,
                    revoked_at,
                    ..session_token(id, "operator")
                };
                tokens.put_session_token(&token).unwrap();
            }
            for (id, deleted_at) in [("dead", Some(CUTOFF - 1.0)), ("live", None)] {
                let row = SessionRecord {
                    deleted_at,
                    ..session(id)
                };
                tx.session_store().upsert(&row).unwrap();
            }
            for (id, lease_expires_at, deleted_at) in [
                ("dead", FAR, Some(CUTOFF - 1.0)),
                ("expired", CUTOFF - 1.0, None),
                ("live", FAR, None),
            ] {
                let row = LeaseRecord {
                    lease_expires_at,
                    deleted_at,
                    ..lease(id, "alice")
                };
                tx.lease_store().put_lease(&row).unwrap();
            }
            for (id, resolved_at) in [
                ("a-old", Some(CUTOFF - 1.0)),
                ("a-at-cutoff", Some(CUTOFF)),
                ("a-pending", None),
            ] {
                let row = ApprovalRecord {
                    resolved_at,
                    ..approval(id, 1.0)
                };
                tx.approval_store().put_approval(&row).unwrap();
            }
            let targets = tx.graphical_target_store();
            targets.put_graphical_target(&target("gt-1")).unwrap();
        });

        assert_eq!(engine.reap(NOW, RETENTION).unwrap(), 8);
        assert_eq!(engine.reap(NOW, RETENTION).unwrap(), 0);

        commit(engine, |tx| {
            let tokens = tx.token_store();
            assert!(tokens.get_resume_token("valid").unwrap().is_some());
            assert_eq!(tokens.get_resume_token("exp-old").unwrap(), None);
            for (id, live) in [("s-exp", false), ("s-rev", false), ("s-live", true)] {
                let row = tokens.get_session_token(id, "operator").unwrap();
                assert_eq!(row.is_some(), live, "{id}");
            }
            assert_eq!(tx.session_store().get("dead").unwrap(), None);
            assert!(tx.session_store().get("live").unwrap().is_some());
            assert_eq!(tx.lease_store().get_lease("expired").unwrap(), None);
            assert!(tx.lease_store().get_lease("live").unwrap().is_some());
            let approvals = tx.approval_store();
            assert_eq!(approvals.get_approval("a-old").unwrap(), None);
            assert!(approvals.get_approval("a-at-cutoff").unwrap().is_some());
            assert!(approvals.get_approval("a-pending").unwrap().is_some());
            let targets = tx.graphical_target_store();
            assert_eq!(targets.list_graphical_targets().unwrap().len(), 1);
        });
    });
}

#[test]
fn the_audit_head_only_moves_forward() {
    each_engine(|engine| {
        let head = || {
            engine
                .audit_head()
                .unwrap()
                .map(|head| (head.seq, head.record_hash))
        };
        assert_eq!(head(), None);
        for (seq, hash, expected) in [
            (1, "aa", (1, "aa")),
            (2, "bb", (2, "bb")),
            (1, "zz", (2, "bb")),
            (2, "zz", (2, "bb")),
            (3, "cc", (3, "cc")),
        ] {
            engine.set_audit_head(seq, hash).unwrap();
            assert_eq!(head(), Some((expected.0, expected.1.to_owned())));
        }
    });
}

#[test]
fn engines_are_shareable() {
    fn check<T: Send + Sync + ?Sized>() {}
    check::<Arc<dyn Engine>>();
}

/// A URL of another kind of database is refused, and may hold a password.
#[test]
fn a_database_url_is_never_told() {
    for url in [
        "postgres://ops:hunter2@db/uterm", // pragma: allowlist secret
        "sqlite://ops:hunter2@db/uterm",   // pragma: allowlist secret
        "sqlite:///nowhere/hunter2/%00/db",
    ] {
        let config = Config::sqlite(url);
        let shown = format!("{config:?}");
        assert!(!shown.contains("ops:hunter2"), "{shown}");
        let error = bootstrap::new(config).open().unwrap_err();
        assert!(
            !format!("{error} {error:?}").contains("hunter2"),
            "{error:?}"
        );
    }
}
