// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A database written by Python reads the same here, and one written here
//! reads the same in Python.

// Reason: a broken fixture should stop the test where it broke.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use provide_uterm::controlplane::{
    bootstrap, ApprovalRecord, ApprovalState, Config, Engine, LeaseRecord, LifecycleState,
    ResumeTokenRecord, SessionRecord, SessionTokenRecord, SshKeyRecord, Visibility,
};
use rusqlite::Connection;
use serde_json::{json, Value};

fn testdata(name: &str) -> PathBuf {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-go/controlplane/sqlite/testdata"
    ))
    .join(name)
}

fn golden() -> Value {
    let text = std::fs::read_to_string(testdata("golden_py.json")).expect("golden JSON file");
    serde_json::from_str(&text).expect("golden JSON")
}

fn engine(path: &Path) -> std::sync::Arc<dyn Engine> {
    bootstrap::new(Config::sqlite(path.to_str().expect("UTF-8 path")))
}

fn rows<'a>(golden: &'a Value, table: &str) -> &'a [Value] {
    golden[table].as_array().expect("a table of rows")
}

fn text(row: &Value, key: &str) -> String {
    opt_text(row, key).expect("a string")
}

fn opt_text(row: &Value, key: &str) -> Option<String> {
    row[key].as_str().map(str::to_owned)
}

fn time(row: &Value, key: &str) -> f64 {
    row[key].as_f64().expect("a number")
}

/// Reads every golden record through the engine, in the golden's own shape.
fn read_all(engine: &dyn Engine, golden: &Value) -> Value {
    let mut tx = engine.begin().expect("begin");
    let mut sessions = Vec::new();
    for row in rows(golden, "sessions") {
        let got = tx.session_store().get(&text(row, "session_id"));
        let got = got.expect("get").expect("the session");
        sessions.push(json!({
            "session_id": got.session_id,
            "display_name": got.display_name,
            "connector_type": got.connector_type,
            "owner": got.owner,
            "visibility": got.visibility.as_str(),
            "lifecycle_state": got.lifecycle_state.as_str(),
            "created_at": got.created_at,
            "updated_at": got.updated_at,
            "deleted_at": got.deleted_at,
        }));
    }
    let mut session_tokens = Vec::new();
    for row in rows(golden, "session_tokens") {
        let (id, kind) = (text(row, "session_id"), text(row, "token_kind"));
        let got = tx.token_store().get_session_token(&id, &kind);
        let got = got.expect("get").expect("the session token");
        session_tokens.push(json!({
            "session_id": got.session_id,
            "token_kind": got.token_kind,
            "token_value": got.token_value,
            "created_at": got.created_at,
            "expires_at": got.expires_at,
            "revoked_at": got.revoked_at,
        }));
    }
    let mut resume_tokens = Vec::new();
    for row in rows(golden, "resume_tokens") {
        let got = tx.token_store().get_resume_token(&text(row, "token_value"));
        let got = got.expect("get").expect("the resume token");
        resume_tokens.push(json!({
            "token_value": got.token_value,
            "session_id": got.session_id,
            "role": got.role,
            "created_at": got.created_at,
            "expires_at": got.expires_at,
            "was_hijack_owner": got.was_hijack_owner,
            "revoked_at": got.revoked_at,
            "holder": got.holder,
        }));
    }
    let mut approvals = Vec::new();
    for row in rows(golden, "approvals") {
        let got = tx.approval_store().get_approval(&text(row, "approval_id"));
        let got = got.expect("get").expect("the approval");
        approvals.push(json!({
            "approval_id": got.approval_id,
            "session_id": got.session_id,
            "command": got.command,
            "requested_by": got.requested_by,
            "state": got.state.as_str(),
            "created_at": got.created_at,
            "resolved_at": got.resolved_at,
            "resolved_by": got.resolved_by,
        }));
    }
    let mut leases = Vec::new();
    for row in rows(golden, "leases") {
        let got = tx.lease_store().get_lease(&text(row, "session_id"));
        let got = got.expect("get").expect("the lease");
        leases.push(json!({
            "session_id": got.session_id,
            "hijack_id": got.hijack_id,
            "owner": got.owner,
            "lease_expires_at": got.lease_expires_at,
            "created_at": got.created_at,
            "deleted_at": got.deleted_at,
        }));
    }
    let mut ssh_keys = Vec::new();
    for row in rows(golden, "ssh_keys") {
        let got = tx.ssh_key_store().get_ssh_key(&text(row, "fingerprint"));
        let got = got.expect("get").expect("the key");
        ssh_keys.push(json!({
            "fingerprint": got.fingerprint,
            "public_key": got.public_key,
            "key_type": got.key_type,
            "name": got.name,
            "subject_id": got.subject_id,
            "tenant_id": got.tenant_id,
            "role": got.role,
            "created_at": got.created_at,
            "created_by": got.created_by,
            "last_seen_at": got.last_seen_at,
            "last_used_at": got.last_used_at,
            "expires_at": got.expires_at,
        }));
    }
    drop(tx);
    let head = engine.audit_head().expect("audit_head").expect("a head");
    json!({
        "sessions": sessions,
        "session_tokens": session_tokens,
        "resume_tokens": resume_tokens,
        "approvals": approvals,
        "leases": leases,
        "ssh_keys": ssh_keys,
        "audit_head": {"seq": head.seq, "record_hash": head.record_hash},
    })
}

/// Writes every golden record.
fn write_all(engine: &dyn Engine, golden: &Value) {
    let mut tx = engine.begin().expect("begin");
    for row in rows(golden, "sessions") {
        let record = SessionRecord {
            session_id: text(row, "session_id"),
            display_name: text(row, "display_name"),
            connector_type: text(row, "connector_type"),
            owner: opt_text(row, "owner"),
            visibility: Visibility::parse(&text(row, "visibility")).expect("visibility"),
            lifecycle_state: LifecycleState::parse(&text(row, "lifecycle_state")).expect("state"),
            created_at: time(row, "created_at"),
            updated_at: time(row, "updated_at"),
            deleted_at: row["deleted_at"].as_f64(),
        };
        tx.session_store().upsert(&record).expect("upsert");
    }
    for row in rows(golden, "session_tokens") {
        let record = SessionTokenRecord {
            session_id: text(row, "session_id"),
            token_kind: text(row, "token_kind"),
            token_value: text(row, "token_value"),
            created_at: time(row, "created_at"),
            expires_at: row["expires_at"].as_f64(),
            revoked_at: row["revoked_at"].as_f64(),
        };
        let stored = tx.token_store().put_session_token(&record);
        stored.expect("put_session_token");
    }
    for row in rows(golden, "resume_tokens") {
        let record = ResumeTokenRecord {
            token_value: text(row, "token_value"),
            session_id: text(row, "session_id"),
            role: text(row, "role"),
            created_at: time(row, "created_at"),
            expires_at: time(row, "expires_at"),
            was_hijack_owner: row["was_hijack_owner"].as_bool().expect("a boolean"),
            revoked_at: row["revoked_at"].as_f64(),
            holder: opt_text(row, "holder"),
        };
        let stored = tx.token_store().create_resume_token(&record);
        stored.expect("create_resume_token");
    }
    for row in rows(golden, "approvals") {
        let record = ApprovalRecord {
            approval_id: text(row, "approval_id"),
            session_id: text(row, "session_id"),
            command: text(row, "command"),
            requested_by: opt_text(row, "requested_by"),
            state: ApprovalState::parse(&text(row, "state")).expect("state"),
            created_at: time(row, "created_at"),
            resolved_at: row["resolved_at"].as_f64(),
            resolved_by: opt_text(row, "resolved_by"),
        };
        let stored = tx.approval_store().put_approval(&record);
        stored.expect("put_approval");
    }
    for row in rows(golden, "leases") {
        let record = LeaseRecord {
            session_id: text(row, "session_id"),
            hijack_id: text(row, "hijack_id"),
            owner: text(row, "owner"),
            lease_expires_at: time(row, "lease_expires_at"),
            created_at: time(row, "created_at"),
            deleted_at: row["deleted_at"].as_f64(),
        };
        tx.lease_store().put_lease(&record).expect("put_lease");
    }
    for row in rows(golden, "ssh_keys") {
        let record = SshKeyRecord {
            fingerprint: text(row, "fingerprint"),
            public_key: text(row, "public_key"),
            key_type: text(row, "key_type"),
            name: text(row, "name"),
            subject_id: text(row, "subject_id"),
            tenant_id: opt_text(row, "tenant_id"),
            role: text(row, "role"),
            created_at: time(row, "created_at"),
            created_by: text(row, "created_by"),
            last_seen_at: time(row, "last_seen_at"),
            last_used_at: row["last_used_at"].as_f64(),
            expires_at: row["expires_at"].as_f64(),
        };
        let added = tx.ssh_key_store().add_ssh_key(&record);
        assert!(added.expect("add_ssh_key"));
    }
    tx.commit().expect("commit");
    let head = &golden["audit_head"];
    engine
        .set_audit_head(
            head["seq"].as_i64().expect("a sequence"),
            &text(head, "record_hash"),
        )
        .expect("set_audit_head");
}

/// Each table's and index's `CREATE` text.
fn schema(path: &Path) -> BTreeMap<String, String> {
    let raw = Connection::open(path).expect("open");
    let mut statement = raw
        .prepare("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL")
        .expect("prepare");
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query");
    rows.collect::<rusqlite::Result<_>>().expect("rows")
}

#[test]
fn python_to_rust() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("python.db");
    std::fs::copy(testdata("golden_py.sqlite"), &path).expect("copy");
    let golden = golden();
    let engine = engine(&path);
    engine.migrate().expect("migrate");
    assert_eq!(read_all(engine.as_ref(), &golden), golden);
}

#[test]
fn the_schema_text_is_pythons() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("rust.db");
    engine(&path).migrate().expect("migrate");
    let ours = schema(&path);
    let theirs = schema(&testdata("golden_py.sqlite"));
    assert!(!theirs.is_empty());
    assert_eq!(ours, theirs);
}

#[test]
fn rust_to_python() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("rust.db");
    let golden = golden();
    let engine = engine(&path);
    engine.migrate().expect("migrate");
    write_all(engine.as_ref(), &golden);
    assert_eq!(read_all(engine.as_ref(), &golden), golden);
    engine.close().expect("close");

    let run = Command::new("uv")
        .args(["run", "python"])
        .arg(testdata("validate_cross.py"))
        .arg(&path)
        .arg(testdata("golden_py.json"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .output();
    let output = match run {
        // The Python toolchain is optional here, as in the Go port's test.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        other => other.expect("run uv"),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("CROSS_COMPAT_OK"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
