// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the corpus the TypeScript port records from Python's memory
//! backend. Sections about what a store does run on `SQLite` too; those about
//! overlapping transactions cannot, since `SQLite` serialises them.

// Reason: a broken fixture should stop the test where it broke.
#![allow(clippy::expect_used)]

use provide_uterm::controlplane::sqlite::resolve_database_path;
use provide_uterm::controlplane::{
    bootstrap, ApprovalRecord, ApprovalState, Backend, Config, Engine, EngineCapabilities,
    LeaseRecord, LifecycleState, ResumeTokenRecord, SessionRecord, SessionTokenRecord, Transaction,
    Visibility,
};
use serde_json::{json, Value};

const NOW: f64 = 1000.0;

fn golden(section: &str) -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/controlplane_golden.json"
    );
    let text = std::fs::read_to_string(path).expect("golden corpus");
    let mut corpus: Value = serde_json::from_str(&text).expect("golden JSON");
    corpus
        .get_mut(section)
        .expect("a section of the corpus")
        .take()
}

fn begin(engine: &dyn Engine) -> Box<dyn Transaction> {
    engine.begin().expect("begin")
}

/// Runs `test` on a fresh engine of each backend.
fn each_engine(test: impl Fn(&dyn Engine)) {
    for config in [Config::default(), Config::sqlite(":memory:")] {
        let engine = bootstrap::new(config);
        engine.migrate().expect("migrate");
        test(engine.as_ref());
    }
}

fn session(id: &str, deleted_at: Option<f64>) -> SessionRecord {
    SessionRecord {
        session_id: id.to_owned(),
        display_name: id.to_owned(),
        connector_type: "shell".to_owned(),
        owner: Some("alice".to_owned()),
        visibility: Visibility::Operator,
        lifecycle_state: if deleted_at.is_some() {
            LifecycleState::Deleted
        } else {
            LifecycleState::Running
        },
        created_at: 1.0,
        updated_at: 1.0,
        deleted_at,
    }
}

fn approval(id: &str, created_at: f64, resolved_at: Option<f64>) -> ApprovalRecord {
    ApprovalRecord {
        approval_id: id.to_owned(),
        session_id: "s".to_owned(),
        command: "rm -rf /".to_owned(),
        requested_by: Some("alice".to_owned()),
        state: if resolved_at.is_some() {
            ApprovalState::Approved
        } else {
            ApprovalState::Pending
        },
        created_at,
        resolved_at,
        resolved_by: None,
    }
}

fn resume(value: &str, expires_at: f64, revoked_at: Option<f64>) -> ResumeTokenRecord {
    ResumeTokenRecord {
        token_value: value.to_owned(),
        session_id: "s".to_owned(),
        role: "operator".to_owned(),
        created_at: 1.0,
        expires_at,
        was_hijack_owner: false,
        revoked_at,
        holder: None,
    }
}

fn session_token(kind: &str, value: &str, created_at: f64) -> SessionTokenRecord {
    SessionTokenRecord {
        session_id: "s".to_owned(),
        token_kind: kind.to_owned(),
        token_value: value.to_owned(),
        created_at,
        expires_at: None,
        revoked_at: None,
    }
}

fn lease(session_id: &str, owner: &str, expires_at: f64, deleted_at: Option<f64>) -> LeaseRecord {
    LeaseRecord {
        session_id: session_id.to_owned(),
        hijack_id: format!("h-{owner}"),
        owner: owner.to_owned(),
        lease_expires_at: expires_at,
        created_at: NOW,
        deleted_at,
    }
}

fn put_lease(tx: &mut dyn Transaction, session_id: &str, owner: &str) {
    tx.lease_store()
        .put_lease(&lease(session_id, owner, NOW + 60.0, None))
        .expect("put_lease");
}

fn lease_owner(tx: &mut dyn Transaction, session_id: &str) -> Option<String> {
    tx.lease_store()
        .get_lease(session_id)
        .expect("get_lease")
        .map(|row| row.owner)
}

#[test]
fn conflict() {
    let engine = bootstrap::new(Config::default());
    let mut first = begin(engine.as_ref());
    let mut second = begin(engine.as_ref());
    put_lease(first.as_mut(), "s1", "alice");
    put_lease(second.as_mut(), "s1", "bob");
    first.commit().expect("the first commit wins");
    let loser = second.commit().map_err(|error| error.to_string());
    let got = json!({
        "loser_error": loser.err(),
        "second_is_closed": second.is_closed(),
        "winner": lease_owner(begin(engine.as_ref()).as_mut(), "s1"),
    });
    assert_eq!(got, golden("conflict"));
}

#[test]
fn disjoint() {
    let engine = bootstrap::new(Config::default());
    let mut first = begin(engine.as_ref());
    let mut second = begin(engine.as_ref());
    put_lease(first.as_mut(), "s1", "alice");
    put_lease(second.as_mut(), "s2", "bob");
    first.commit().expect("commit");
    second.commit().expect("commit");
    let mut check = begin(engine.as_ref());
    let got = json!({
        "s1": lease_owner(check.as_mut(), "s1"),
        "s2": lease_owner(check.as_mut(), "s2"),
    });
    assert_eq!(got, golden("disjoint"));
}

#[test]
fn isolation() {
    let engine = bootstrap::new(Config::default());
    let engine = engine.as_ref();
    let mut writer = begin(engine);
    put_lease(writer.as_mut(), "s1", "alice");
    let mut reader = begin(engine);
    let before = lease_owner(reader.as_mut(), "s1");
    let own = lease_owner(writer.as_mut(), "s1");
    writer.commit().expect("commit");
    let same_reader = lease_owner(reader.as_mut(), "s1");
    let fresh = lease_owner(begin(engine).as_mut(), "s1");
    let mut rolled_back = begin(engine);
    put_lease(rolled_back.as_mut(), "s2", "bob");
    rolled_back.rollback().expect("rollback");
    let rolled = lease_owner(begin(engine).as_mut(), "s2");
    let mut twice = begin(engine);
    twice.commit().expect("commit");
    twice.commit().expect("commit again");
    let got = json!({
        "another_transaction_cannot_see_it": before.is_none(),
        "its_own_writes_are_visible_to_it": own,
        "a_reader_that_started_earlier_still_cannot": same_reader.is_none(),
        "a_new_transaction_can": fresh,
        "a_rollback_leaves_nothing": rolled.is_none(),
        "committing_twice_is_a_no_op": twice.is_closed(),
    });
    assert_eq!(got, golden("isolation"));
}

#[test]
fn reap() {
    each_engine(|engine| {
        let mut tx = begin(engine);
        for row in [
            lease("expired", "a", 899.0, None),
            lease("on-the-cutoff", "b", 900.0, None),
            lease("live", "c", NOW + 60.0, None),
            lease("soft-deleted", "d", NOW + 60.0, Some(899.0)),
        ] {
            tx.lease_store().put_lease(&row).expect("put_lease");
        }
        let tokens = tx.token_store();
        for row in [
            resume("old", 899.0, None),
            resume("fresh", NOW + 60.0, None),
            resume("revoked", NOW + 60.0, Some(899.0)),
        ] {
            tokens.create_resume_token(&row).expect("create");
        }
        tokens
            .put_session_token(&session_token("never-expires", "t", 1.0))
            .expect("put_session_token");
        for row in [session("gone", Some(899.0)), session("here", None)] {
            tx.session_store().upsert(&row).expect("upsert");
        }
        for row in [
            approval("settled", 1.0, Some(899.0)),
            approval("waiting", 1.0, None),
        ] {
            tx.approval_store().put_approval(&row).expect("put");
        }
        tx.commit().expect("commit");

        let removed = engine.reap(NOW, 100).expect("reap");

        let mut after = begin(engine);
        let mut leases = Vec::new();
        for id in ["expired", "live", "on-the-cutoff", "soft-deleted"] {
            if lease_owner(after.as_mut(), id).is_some() {
                leases.push(id);
            }
        }
        let tokens = after.token_store();
        let resumes: Vec<&str> = ["fresh", "old", "revoked"]
            .into_iter()
            .filter(|id| tokens.get_resume_token(id).expect("get").is_some())
            .collect();
        let kept = tokens.get_session_token("s", "never-expires");
        let session_tokens: Vec<String> = kept
            .expect("get_session_token")
            .map(|row| format!("{}:{}", row.session_id, row.token_kind))
            .into_iter()
            .collect();
        let store = after.session_store();
        let sessions: Vec<&str> = ["gone", "here"]
            .into_iter()
            .filter(|id| store.get(id).expect("get").is_some())
            .collect();
        let store = after.approval_store();
        let approvals: Vec<&str> = ["settled", "waiting"]
            .into_iter()
            .filter(|id| store.get_approval(id).expect("get").is_some())
            .collect();
        let got = json!({
            "cutoff": NOW - 100.0,
            "removed": removed,
            "survivors": {
                "leases": leases,
                "resume_tokens": resumes,
                "session_tokens": session_tokens,
                "sessions": sessions,
                "approvals": approvals,
            },
        });
        assert_eq!(got, golden("reap"));
    });
}

#[test]
fn audit_head() {
    each_engine(|engine| {
        let head = || {
            engine
                .audit_head()
                .expect("audit_head")
                .map(|head| json!([head.seq, head.record_hash]))
        };
        let set = |seq, hash: &str| {
            engine.set_audit_head(seq, hash).expect("set_audit_head");
            head()
        };
        let starts_empty = head().is_none();
        let got = json!({
            "starts_empty": starts_empty,
            "after_first": set(5, "hash-5"),
            "a_lower_sequence_is_ignored": set(4, "hash-4"),
            "an_equal_sequence_is_ignored": set(5, "hash-5-again"),
            "a_higher_sequence_moves_it": set(6, "hash-6"),
        });
        assert_eq!(got, golden("audit_head"));
    });
}

#[test]
fn stores() {
    each_engine(|engine| {
        let mut tx = begin(engine);
        let approvals = tx.approval_store();
        for row in [
            approval("c", 2.0, None),
            approval("a", 2.0, None),
            approval("b", 1.0, None),
            approval("done", 0.5, Some(1.0)),
        ] {
            approvals.put_approval(&row).expect("put_approval");
        }
        let pending: Vec<String> = approvals
            .list_pending()
            .expect("list_pending")
            .into_iter()
            .map(|row| row.approval_id)
            .collect();
        let done = approvals.get_approval("done").expect("get_approval");

        let tokens = tx.token_store();
        for value in ["live", "dead"] {
            let row = resume(value, NOW + 60.0, None);
            tokens.create_resume_token(&row).expect("create");
        }
        tokens.revoke_resume_token("dead", NOW).expect("revoke");
        for (value, at) in [("v1", 1.0), ("v2", 2.0)] {
            let row = session_token("join", value, at);
            tokens.put_session_token(&row).expect("put");
        }
        let dead = tokens.get_resume_token("dead").expect("get");
        let live = tokens.get_resume_token("live").expect("get");
        let joined = tokens.get_session_token("s", "join").expect("get");

        let sessions = tx.session_store();
        sessions.upsert(&session("s1", None)).expect("upsert");
        sessions.mark_deleted("s1", NOW).expect("mark");
        sessions.mark_deleted("never-existed", NOW).expect("mark");
        let deleted = sessions.get("s1").expect("get");

        put_lease(tx.as_mut(), "s1", "alice");
        for id in ["s1", "never-existed"] {
            tx.lease_store().clear_lease(id).expect("clear_lease");
        }
        let got = json!({
            "pending_in_order": pending,
            "a_resolved_approval_is_not_pending": done.is_some(),
            "a_revoked_resume_token_reads_as_absent": dead.is_none(),
            "a_live_one_does_not": live.map(|row| row.token_value),
            "a_session_token_is_keyed_by_kind": joined.map(|row| row.token_value),
            "a_deleted_session_keeps_its_row": {
                "lifecycle_state": deleted.as_ref().map(|row| row.lifecycle_state.as_str()),
                "deleted_at": deleted.as_ref().and_then(|row| row.deleted_at),
            },
            "clearing_a_lease_that_is_not_there_is_fine":
                lease_owner(tx.as_mut(), "s1").is_none(),
        });
        assert_eq!(got, golden("stores"));
    });
}

/// What a database URL opens, or why it is refused.
#[test]
fn database_urls() {
    let rows = golden("database_url");
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 30);
    for row in rows {
        let url = row["url"].as_str().unwrap();
        let (path, error) = match resolve_database_path(url) {
            Ok(path) => (Some(path), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let got = json!({"url": url, "path": path, "error": error});
        assert_eq!(got, *row);
    }
}

#[test]
fn configuration() {
    let refusal = "postgres".parse::<Backend>().map_err(|e| e.to_string());
    assert_eq!(json!(refusal.err()), golden("bootstrap")["unknown_backend"]);
    let config = Config::default();
    assert_eq!(
        json!({"backend": config.backend.as_str(), "database_url": config.database_url}),
        golden("default_config")
    );
    let capabilities = EngineCapabilities::default();
    assert_eq!(
        json!({
            "supports_migrations": capabilities.supports_migrations,
            "supports_retries": capabilities.supports_retries,
            "supports_transactions": capabilities.supports_transactions,
        }),
        golden("capabilities")
    );
}
