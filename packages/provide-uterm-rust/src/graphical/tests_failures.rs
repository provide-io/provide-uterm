// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a failing store turns into. The real engines only fail on genuine
//! faults, so a wrapper around the memory engine injects them.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;

use super::tests::{def, tenant, wants, BROKEN};
use super::*;
use crate::controlplane::{
    bootstrap, ApprovalStore, AuditHead, Config, ControlPlaneError, Engine, EngineCapabilities,
    GraphicalTargetRecord, GraphicalTargetStore, LeaseStore, Result, SessionStore, SshKeyStore,
    TokenStore, Transaction,
};

/// The operation that fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Get,
    List,
    Put,
    Full,
    Delete,
    Begin,
    Commit,
}

struct FaultyEngine {
    inner: Arc<dyn Engine>,
    fault: Mutex<Fault>,
}

struct FaultyTransaction {
    // Reads take `&self` but the store is only reachable through `&mut`.
    inner: Mutex<Box<dyn Transaction>>,
    fault: Fault,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn injected() -> ControlPlaneError {
    ControlPlaneError::Connection("/var/lib/secret-path exploded".to_owned())
}

impl FaultyTransaction {
    fn unless(&self, fault: Fault) -> Result<()> {
        if self.fault == fault {
            Err(injected())
        } else {
            Ok(())
        }
    }
}

impl FaultyTransaction {
    fn rows<T>(&self, pick: impl FnOnce(Vec<GraphicalTargetRecord>) -> T) -> Result<T> {
        let mut inner = lock(&self.inner);
        let rows = inner.graphical_target_store().list_graphical_targets()?;
        Ok(pick(rows))
    }

    fn inner(&mut self) -> &mut dyn Transaction {
        self.inner
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
    }
}

impl Engine for FaultyEngine {
    fn capabilities(&self) -> EngineCapabilities {
        self.inner.capabilities()
    }
    fn open(&self) -> Result<()> {
        self.inner.open()
    }
    fn close(&self) -> Result<()> {
        self.inner.close()
    }
    fn migrate(&self) -> Result<()> {
        self.inner.migrate()
    }
    fn begin(&self) -> Result<Box<dyn Transaction>> {
        let fault = *lock(&self.fault);
        if fault == Fault::Begin {
            return Err(injected());
        }
        let inner = self.inner.begin()?;
        Ok(Box::new(FaultyTransaction {
            inner: Mutex::new(inner),
            fault,
        }))
    }
    fn reap(&self, now: f64, retention_s: u32) -> Result<usize> {
        self.inner.reap(now, retention_s)
    }
    fn audit_head(&self) -> Result<Option<AuditHead>> {
        self.inner.audit_head()
    }
    fn set_audit_head(&self, seq: i64, record_hash: &str) -> Result<()> {
        self.inner.set_audit_head(seq, record_hash)
    }
}

impl Transaction for FaultyTransaction {
    fn commit(&mut self) -> Result<()> {
        self.unless(Fault::Commit)?;
        self.inner().commit()
    }
    fn rollback(&mut self) -> Result<()> {
        self.inner().rollback()
    }
    fn is_closed(&self) -> bool {
        lock(&self.inner).is_closed()
    }
    fn session_store(&mut self) -> &mut dyn SessionStore {
        self.inner().session_store()
    }
    fn token_store(&mut self) -> &mut dyn TokenStore {
        self.inner().token_store()
    }
    fn approval_store(&mut self) -> &mut dyn ApprovalStore {
        self.inner().approval_store()
    }
    fn lease_store(&mut self) -> &mut dyn LeaseStore {
        self.inner().lease_store()
    }
    fn graphical_target_store(&mut self) -> &mut dyn GraphicalTargetStore {
        self
    }
    fn ssh_key_store(&mut self) -> &mut dyn SshKeyStore {
        self.inner().ssh_key_store()
    }
}

impl GraphicalTargetStore for FaultyTransaction {
    fn put_graphical_target(&mut self, record: &GraphicalTargetRecord) -> Result<()> {
        self.unless(Fault::Put)?;
        if self.fault == Fault::Full {
            return Err(ControlPlaneError::Limit {
                table: "graphical target",
                limit: 1,
            });
        }
        self.inner()
            .graphical_target_store()
            .put_graphical_target(record)
    }
    fn get_graphical_target(&self, target_id: &str) -> Result<Option<GraphicalTargetRecord>> {
        self.unless(Fault::Get)?;
        self.rows(|rows| rows.into_iter().find(|row| row.target_id == target_id))
    }
    fn list_graphical_targets(&self) -> Result<Vec<GraphicalTargetRecord>> {
        self.unless(Fault::List)?;
        self.rows(|rows| rows)
    }
    fn delete_graphical_target(&mut self, target_id: &str) -> Result<bool> {
        self.unless(Fault::Delete)?;
        self.inner()
            .graphical_target_store()
            .delete_graphical_target(target_id)
    }
}

fn faulty(fault: Fault) -> Arc<FaultyEngine> {
    Arc::new(FaultyEngine {
        inner: bootstrap::new(Config::default()),
        fault: Mutex::new(fault),
    })
}

/// A registry over an engine holding acme's `gt-1`, which then starts failing.
fn registry(fault: Fault) -> ControlPlaneRegistry {
    let engine = faulty(Fault::None);
    let registry = ControlPlaneRegistry::new(engine.clone());
    registry
        .create(&tenant("acme"), &def("gt-1", "acme"))
        .unwrap();
    *lock(&engine.fault) = fault;
    registry
}

fn stored(engine: &dyn Engine) -> GraphicalTargetRecord {
    let mut tx = engine.begin().unwrap();
    let rows = tx
        .graphical_target_store()
        .list_graphical_targets()
        .unwrap();
    rows.into_iter().next().unwrap()
}

fn store(engine: &dyn Engine, change: impl FnOnce(&mut GraphicalTargetRecord)) {
    let mut row = stored(engine);
    change(&mut row);
    let mut tx = engine.begin().unwrap();
    tx.graphical_target_store()
        .put_graphical_target(&row)
        .unwrap();
    tx.commit().unwrap();
}

#[test]
fn a_failed_read_is_not_an_absence() {
    let (acme, target) = (tenant("acme"), def("gt-1", "acme"));
    for fault in [Fault::Get, Fault::Begin] {
        let registry = registry(fault);
        wants(registry.get(&acme, "gt-1"), ErrorCode::Backend);
        wants(registry.create(&acme, &target), ErrorCode::Backend);
        wants(registry.update(&acme, &target), ErrorCode::Backend);
        wants(registry.delete(&acme, "gt-1"), ErrorCode::Backend);
    }
    for fault in [Fault::List, Fault::Begin] {
        wants(registry(fault).list(&acme), ErrorCode::Backend);
    }
}

#[test]
fn a_failed_write_is_a_backend_error_that_names_nothing() {
    let acme = tenant("acme");
    let failing = registry(Fault::Put);
    wants(
        failing.update(&acme, &def("gt-1", "acme")),
        ErrorCode::Backend,
    );
    let error = failing.create(&acme, &def("gt-2", "acme")).unwrap_err();
    assert_eq!(error.code, ErrorCode::Backend);
    assert!(!format!("{error} {error:?}").contains("secret-path"));
    wants(
        registry(Fault::Delete).delete(&acme, "gt-1"),
        ErrorCode::Backend,
    );
}

#[test]
fn a_full_store_is_a_conflict() {
    let full = registry(Fault::Full);
    let error = full
        .create(&tenant("acme"), &def("gt-2", "acme"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "graphical target limit reached");
}

#[test]
fn a_failed_commit_is_a_conflict() {
    let (acme, failing) = (tenant("acme"), registry(Fault::Commit));
    wants(
        failing.create(&acme, &def("gt-2", "acme")),
        ErrorCode::Conflict,
    );
    wants(
        failing.update(&acme, &def("gt-1", "acme")),
        ErrorCode::Conflict,
    );
    wants(failing.delete(&acme, "gt-1"), ErrorCode::Conflict);
}

#[test]
fn scope_and_payload_are_checked_before_the_store() {
    // Reaching the store would be a backend error.
    let (acme, failing) = (tenant("acme"), registry(Fault::Begin));
    wants(
        failing.create(&BROKEN, &def("gt-1", "acme")),
        ErrorCode::Forbidden,
    );
    wants(
        failing.update(&BROKEN, &def("gt-1", "acme")),
        ErrorCode::Forbidden,
    );
    wants(failing.delete(&BROKEN, "gt-1"), ErrorCode::Forbidden);
    wants(
        failing.update(&acme, &def("gt-1", "other")),
        ErrorCode::Forbidden,
    );
    wants(
        failing.create(&acme, &def("bad id", "acme")),
        ErrorCode::Invalid,
    );
    wants(
        failing.update(&acme, &def("bad id", "acme")),
        ErrorCode::Invalid,
    );
}

#[test]
fn a_stored_config_that_is_not_an_object_reads_as_empty() {
    let engine = faulty(Fault::None);
    let registry = ControlPlaneRegistry::new(engine.clone());
    let acme = tenant("acme");
    registry.create(&acme, &def("gt-1", "acme")).unwrap();
    let deep = "[".repeat(100_000);
    for config in ["[1,2,3]", "not-json", "\"str\"", "", &deep] {
        store(engine.as_ref(), |row| config.clone_into(&mut row.config));
        let read = registry.get(&acme, "gt-1").unwrap().unwrap();
        assert!(read.config.is_empty());
    }
}

#[test]
fn a_stored_time_no_timestamp_can_hold_reads_as_the_epoch() {
    let engine = faulty(Fault::None);
    let registry = ControlPlaneRegistry::new(engine.clone());
    let acme = tenant("acme");
    registry.create(&acme, &def("gt-1", "acme")).unwrap();
    for (seconds, at) in [
        (0.0, Timestamp::UNIX_EPOCH),
        (1e300, Timestamp::UNIX_EPOCH),
        (-1e15, Timestamp::UNIX_EPOCH),
        (1.5, Timestamp::constant(1, 500_000_000)),
    ] {
        store(engine.as_ref(), |row| row.updated_at = Some(seconds));
        let read = registry.get(&acme, "gt-1").unwrap().unwrap();
        assert_eq!(read.updated_at, Some(at), "{seconds}");
    }
}

#[test]
fn the_epoch_is_stored_as_zero() {
    let engine = faulty(Fault::None);
    let registry = ControlPlaneRegistry::with_clock(engine.clone(), || Timestamp::UNIX_EPOCH);
    registry
        .create(&tenant("acme"), &def("gt-1", "acme"))
        .unwrap();
    let row = stored(engine.as_ref());
    assert_eq!(row.created_at.to_bits(), 0.0_f64.to_bits());
    assert_eq!(row.updated_at, None);
}

/// The double adds its faults and nothing else, so that what the tests above
/// see is the injected fault.
#[test]
fn without_a_fault_the_double_is_the_engine() {
    let engine = faulty(Fault::None);
    let real = bootstrap::new(Config::default());
    engine.open().unwrap();
    engine.migrate().unwrap();
    assert_eq!(
        format!("{:?}", engine.capabilities()),
        format!("{:?}", real.capabilities())
    );
    engine.set_audit_head(3, "abc").unwrap();
    assert_eq!(engine.audit_head().unwrap().map(|head| head.seq), Some(3));
    assert_eq!(engine.reap(1.0, 60).unwrap(), real.reap(1.0, 60).unwrap());

    let mut tx = engine.begin().unwrap();
    assert_eq!(tx.session_store().get("s").unwrap(), None);
    assert_eq!(tx.token_store().get_session_token("s", "t").unwrap(), None);
    assert_eq!(tx.approval_store().get_approval("a").unwrap(), None);
    assert_eq!(tx.lease_store().get_lease("s").unwrap(), None);
    assert!(!tx.is_closed());
    tx.rollback().unwrap();
    assert!(tx.is_closed());
    engine.close().unwrap();
}
