// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any sequence of operations leaves the two backends in the same state, and
//! any database URL resolves without panicking.

// Reason: a broken fixture should stop the test where it broke.
#![allow(clippy::expect_used)]

use std::sync::Arc;

use proptest::prelude::*;
use provide_uterm::controlplane::sqlite::resolve_database_path;
use provide_uterm::controlplane::{
    bootstrap, ApprovalRecord, ApprovalState, Config, Engine, GraphicalTargetRecord, LeaseRecord,
    LifecycleState, ResumeTokenRecord, SessionRecord, SessionTokenRecord, Transaction, Visibility,
};

/// One store call.
#[derive(Debug, Clone)]
enum Op {
    Upsert(SessionRecord),
    MarkDeleted(String, f64),
    PutSessionToken(SessionTokenRecord),
    CreateResume(ResumeTokenRecord),
    Revoke(String, f64),
    Consume(String, f64),
    PutApproval(ApprovalRecord),
    PutLease(LeaseRecord),
    ClearLease(String),
    PutTarget(GraphicalTargetRecord),
    DeleteTarget(String),
}

/// What happens between transactions.
#[derive(Debug, Clone)]
enum Step {
    Commit(Vec<Op>),
    Rollback(Vec<Op>),
    Reap(f64, u32),
    AuditHead(i64, String),
    Reopen,
}

const IDS: [&str; 4] = ["a", "b", "c'; --", "\u{e9}\0"];

fn id() -> impl Strategy<Value = String> {
    proptest::sample::select(&IDS[..]).prop_map(str::to_owned)
}

fn free_text() -> impl Strategy<Value = String> {
    any::<String>()
}

/// Few distinct times, so that cutoffs are hit exactly.
fn time() -> impl Strategy<Value = f64> {
    prop_oneof![(0..20_i32).prop_map(f64::from), 0.0..2e9_f64]
}

fn opt<T: std::fmt::Debug>(inner: impl Strategy<Value = T>) -> impl Strategy<Value = Option<T>> {
    proptest::option::of(inner)
}

fn op() -> impl Strategy<Value = Op> {
    let visibility = proptest::sample::select(vec![
        Visibility::Public,
        Visibility::Operator,
        Visibility::Private,
    ]);
    let lifecycle = proptest::sample::select(vec![
        LifecycleState::Waiting,
        LifecycleState::Running,
        LifecycleState::Error,
    ]);
    let state = proptest::sample::select(vec![
        ApprovalState::Pending,
        ApprovalState::Approved,
        ApprovalState::Rejected,
    ]);
    let session = (
        id(),
        free_text(),
        opt(free_text()),
        visibility,
        lifecycle,
        time(),
        opt(time()),
    )
        .prop_map(
            |(session_id, name, owner, visibility, lifecycle_state, at, deleted_at)| {
                Op::Upsert(SessionRecord {
                    session_id,
                    display_name: name,
                    connector_type: "shell".to_owned(),
                    owner,
                    visibility,
                    lifecycle_state,
                    created_at: at,
                    updated_at: at,
                    deleted_at,
                })
            },
        );
    let session_token = (id(), id(), "[ -~]{1,8}", time(), opt(time()), opt(time())).prop_map(
        |(session_id, token_kind, token_value, created_at, expires_at, revoked_at)| {
            Op::PutSessionToken(SessionTokenRecord {
                session_id,
                token_kind,
                token_value,
                created_at,
                expires_at,
                revoked_at,
            })
        },
    );
    let resume = (id(), id(), free_text(), time(), any::<bool>(), opt(time())).prop_map(
        |(token_value, session_id, role, expires_at, was_hijack_owner, revoked_at)| {
            Op::CreateResume(ResumeTokenRecord {
                token_value,
                session_id,
                role,
                created_at: 1.0,
                expires_at,
                was_hijack_owner,
                revoked_at,
                holder: None,
            })
        },
    );
    let approval = (
        id(),
        free_text(),
        opt(free_text()),
        state,
        time(),
        opt(time()),
    )
        .prop_map(
            |(approval_id, command, who, state, created_at, resolved_at)| {
                Op::PutApproval(ApprovalRecord {
                    approval_id,
                    session_id: "a".to_owned(),
                    command,
                    requested_by: who.clone(),
                    state,
                    created_at,
                    resolved_at,
                    resolved_by: who,
                })
            },
        );
    let lease = (id(), free_text(), time(), opt(time())).prop_map(
        |(session_id, owner, lease_expires_at, deleted_at)| {
            Op::PutLease(LeaseRecord {
                session_id,
                hijack_id: "h".to_owned(),
                owner,
                lease_expires_at,
                created_at: 1.0,
                deleted_at,
            })
        },
    );
    let target = (
        id(),
        id(),
        free_text(),
        opt(free_text()),
        any::<i64>(),
        any::<bool>(),
        time(),
    )
        .prop_map(|(target_id, tenant_id, name, extra, width, flag, at)| {
            Op::PutTarget(GraphicalTargetRecord {
                target_id,
                tenant_id,
                display_name: name.clone(),
                protocol: "rfb".to_owned(),
                endpoint: extra.clone(),
                secret: extra.clone(),
                width,
                height: 480,
                is_system: flag,
                is_static: !flag,
                ca_secret_ref: extra.clone(),
                client_cert_secret_ref: None,
                client_key_secret_ref: extra,
                config: name,
                created_by: None,
                created_at: at,
                updated_by: None,
                updated_at: flag.then_some(at),
            })
        });
    prop_oneof![
        session,
        session_token,
        resume,
        approval,
        lease,
        target,
        (id(), time()).prop_map(|(id, at)| Op::MarkDeleted(id, at)),
        (id(), time()).prop_map(|(id, at)| Op::Revoke(id, at)),
        (id(), time()).prop_map(|(id, at)| Op::Consume(id, at)),
        id().prop_map(Op::ClearLease),
        id().prop_map(Op::DeleteTarget),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let ops = || proptest::collection::vec(op(), 0..8);
    prop_oneof![
        4 => ops().prop_map(Step::Commit),
        2 => ops().prop_map(Step::Rollback),
        1 => (time(), 0..20_u32).prop_map(|(now, keep)| Step::Reap(now, keep)),
        1 => (0..9_i64, "[0-9a-f]{1,8}").prop_map(|(seq, hash)| Step::AuditHead(seq, hash)),
        1 => Just(Step::Reopen),
    ]
}

/// Applies one operation, returning everything it answered.
fn apply(tx: &mut dyn Transaction, op: &Op) -> String {
    match op {
        Op::Upsert(row) => format!("{:?}", tx.session_store().upsert(row)),
        Op::MarkDeleted(id, at) => format!("{:?}", tx.session_store().mark_deleted(id, *at)),
        Op::PutSessionToken(row) => format!("{:?}", tx.token_store().put_session_token(row)),
        Op::CreateResume(row) => format!("{:?}", tx.token_store().create_resume_token(row)),
        Op::Revoke(id, at) => format!("{:?}", tx.token_store().revoke_resume_token(id, *at)),
        Op::Consume(id, at) => format!("{:?}", tx.token_store().consume_resume_token(id, *at)),
        Op::PutApproval(row) => format!("{:?}", tx.approval_store().put_approval(row)),
        Op::PutLease(row) => format!("{:?}", tx.lease_store().put_lease(row)),
        Op::ClearLease(id) => format!("{:?}", tx.lease_store().clear_lease(id)),
        Op::PutTarget(row) => {
            format!(
                "{:?}",
                tx.graphical_target_store().put_graphical_target(row)
            )
        }
        Op::DeleteTarget(id) => {
            format!(
                "{:?}",
                tx.graphical_target_store().delete_graphical_target(id)
            )
        }
    }
}

/// Everything readable through the stores.
#[derive(Debug, PartialEq)]
struct Observed {
    sessions: Vec<Option<SessionRecord>>,
    session_tokens: Vec<Option<SessionTokenRecord>>,
    resume_tokens: Vec<Option<ResumeTokenRecord>>,
    approvals: Vec<Option<ApprovalRecord>>,
    pending: Vec<ApprovalRecord>,
    leases: Vec<Option<LeaseRecord>>,
    targets: Vec<GraphicalTargetRecord>,
}

fn observe(tx: &mut dyn Transaction) -> Observed {
    let sessions = IDS.map(|id| tx.session_store().get(id).expect("get"));
    let tokens = tx.token_store();
    let pairs = IDS.iter().flat_map(|id| IDS.map(|kind| (*id, kind)));
    let session_tokens = pairs
        .map(|(id, kind)| tokens.get_session_token(id, kind).expect("get"))
        .collect();
    let resume_tokens = IDS.map(|id| tokens.get_resume_token(id).expect("get"));
    let approvals = IDS.map(|id| tx.approval_store().get_approval(id).expect("get"));
    let pending = tx.approval_store().list_pending().expect("list");
    let leases = IDS.map(|id| tx.lease_store().get_lease(id).expect("get"));
    let store = tx.graphical_target_store();
    let targets = store.list_graphical_targets().expect("list");
    for target in &targets {
        let read = store.get_graphical_target(&target.target_id).expect("get");
        assert_eq!(read.as_ref(), Some(target));
    }
    Observed {
        sessions: sessions.into(),
        session_tokens,
        resume_tokens: resume_tokens.into(),
        approvals: approvals.into(),
        pending,
        leases: leases.into(),
        targets,
    }
}

/// Runs `ops` in one transaction on each engine, comparing as it goes.
fn transact(engines: &[Arc<dyn Engine>; 2], ops: &[Op], commit: bool) {
    let [mut memory, mut sqlite] = engines
        .each_ref()
        .map(|engine| engine.begin().expect("begin"));
    for op in ops {
        assert_eq!(apply(memory.as_mut(), op), apply(sqlite.as_mut(), op));
    }
    assert_eq!(observe(memory.as_mut()), observe(sqlite.as_mut()));
    for tx in [&mut memory, &mut sqlite] {
        if commit { tx.commit() } else { tx.rollback() }.expect("close");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn the_backends_agree(steps in proptest::collection::vec(step(), 1..12)) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("cp.db");
        let engines = [
            bootstrap::new(Config::default()),
            bootstrap::new(Config::sqlite(path.to_str().expect("UTF-8 path"))),
        ];
        for engine in &engines {
            engine.migrate().expect("migrate");
        }
        for step in &steps {
            match step {
                Step::Commit(ops) => transact(&engines, ops, true),
                Step::Rollback(ops) => transact(&engines, ops, false),
                // The counts may differ: clearing a lease removes its row from
                // memory at once, and leaves SQLite's for the reaper.
                Step::Reap(now, keep) => for engine in &engines {
                    engine.reap(*now, *keep).expect("reap");
                },
                Step::AuditHead(seq, hash) => for engine in &engines {
                    engine.set_audit_head(*seq, hash).expect("set_audit_head");
                },
                Step::Reopen => engines[1].close().expect("close"),
            }
            transact(&engines, &[], false);
            let [memory, sqlite] = engines.each_ref().map(|engine| engine.audit_head().expect("head"));
            prop_assert_eq!(memory, sqlite);
        }
    }

    #[test]
    fn resolving_a_url_never_panics(url in any::<String>()) {
        let _ = resolve_database_path(&url);
        let _ = resolve_database_path(&format!("sqlite://{url}"));
        let _ = resolve_database_path(&format!("sqlite:///{url}"));
    }

    #[test]
    fn a_path_in_a_url_is_kept(path in "/[a-z0-9_./ -]{1,40}") {
        prop_assert_eq!(resolve_database_path(&format!("sqlite://{path}")).expect("resolves"), path);
    }
}
