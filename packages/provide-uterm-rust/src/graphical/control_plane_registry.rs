// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The durable registry.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value};

use super::model::{now, to_micros};
use super::registry::{owned, restamp, Clock, Overlay};
use super::{Definition, ErrorCode, GraphicalError, Registry, Scope};
use crate::controlplane::{ControlPlaneError, Engine, GraphicalTargetRecord, GraphicalTargetStore};
use crate::pycompat::loads;

/// Registry result.
type Result<T> = std::result::Result<T, GraphicalError>;

/// A registry whose runtime targets live in the control plane.
///
/// Static targets stay in memory. They are seeded from configuration on every
/// boot, and storing them would make a second source of truth that could drift
/// from it.
pub struct ControlPlaneRegistry {
    engine: Arc<dyn Engine>,
    clock: Box<Clock>,
    overlay: Mutex<Overlay>,
}

impl ControlPlaneRegistry {
    /// A registry over a migrated engine. The engine stays the caller's to
    /// close.
    #[must_use]
    pub fn new(engine: Arc<dyn Engine>) -> Self {
        Self::with_clock(engine, now)
    }

    /// [`new`](Self::new) with its own source of creation and update stamps.
    #[must_use]
    pub fn with_clock(
        engine: Arc<dyn Engine>,
        clock: impl Fn() -> Timestamp + Send + Sync + 'static,
    ) -> Self {
        Self {
            engine,
            clock: Box::new(clock),
            overlay: Mutex::default(),
        }
    }

    /// Closes the registry, though not the engine: every scoped operation then
    /// fails.
    pub fn close(&self) {
        self.lock().closed = true;
    }

    fn lock(&self) -> MutexGuard<'_, Overlay> {
        self.overlay.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `work` in a transaction that is always rolled back.
    fn read<T>(&self, work: impl FnOnce(&dyn GraphicalTargetStore) -> Result<T>) -> Result<T> {
        let mut tx = self.engine.begin().map_err(|_| backend())?;
        work(tx.graphical_target_store())
    }

    /// Runs `work` in a transaction committed if it succeeds. A failed commit
    /// is a conflict: the write was well-formed and may be retried.
    fn write<T>(&self, work: impl FnOnce(&mut dyn GraphicalTargetStore) -> Result<T>) -> Result<T> {
        let mut tx = self.engine.begin().map_err(|_| backend())?;
        let value = work(tx.graphical_target_store())?;
        tx.commit().map_err(|_| {
            GraphicalError::new(
                ErrorCode::Conflict,
                "graphical target transaction conflicted",
            )
        })?;
        Ok(value)
    }
}

/// A storage failure. The cause is dropped: this value reaches the REST
/// boundary, and the cause can name the database path or schema.
const fn backend() -> GraphicalError {
    GraphicalError::new(ErrorCode::Backend, "graphical target backend failed")
}

fn load(store: &dyn GraphicalTargetStore, target_id: &str) -> Result<Option<Definition>> {
    let record = store
        .get_graphical_target(target_id)
        .map_err(|_| backend())?;
    Ok(record.map(from_record))
}

fn save(store: &mut dyn GraphicalTargetStore, target: &Definition) -> Result<()> {
    store
        .put_graphical_target(&to_record(target))
        .map_err(|error| match error {
            ControlPlaneError::Limit { .. } => GraphicalError::full(),
            _ => backend(),
        })
}

impl Registry for ControlPlaneRegistry {
    fn get(&self, scope: &Scope, target_id: &str) -> Result<Option<Definition>> {
        let overlay = self.lock();
        overlay.ensure_open(scope)?;
        if let Some(target) = overlay.get(scope, target_id) {
            return Ok(Some(target));
        }
        let target = self.read(|store| load(store, target_id))?;
        Ok(target.filter(|target| scope.permits(&target.tenant_id)))
    }

    fn list(&self, scope: &Scope) -> Result<Vec<Definition>> {
        let overlay = self.lock();
        overlay.ensure_open(scope)?;
        let records = self.read(|store| store.list_graphical_targets().map_err(|_| backend()))?;
        Ok(overlay.merge(scope, records.into_iter().map(from_record)))
    }

    fn create(&self, scope: &Scope, target: &Definition) -> Result<Definition> {
        let overlay = self.lock();
        let target = overlay.creating(scope, target, &self.clock)?;
        self.write(|store| {
            if load(store, &target.target_id)?.is_some() {
                return Err(GraphicalError::already_exists());
            }
            save(store, &target)
        })?;
        Ok(target)
    }

    fn update(&self, scope: &Scope, target: &Definition) -> Result<Definition> {
        let overlay = self.lock();
        let next = overlay.updating(scope, target)?;
        self.write(|store| {
            let current = owned(scope, load(store, &next.target_id)?)?;
            let next = restamp(next, current, &self.clock);
            save(store, &next)?;
            Ok(next)
        })
    }

    fn delete(&self, scope: &Scope, target_id: &str) -> Result<()> {
        let overlay = self.lock();
        overlay.ensure_open(scope)?;
        overlay.ensure_deletable(scope, target_id)?;
        self.write(|store| {
            owned(scope, load(store, target_id)?)?;
            store
                .delete_graphical_target(target_id)
                .map_err(|_| backend())?;
            Ok(())
        })
    }

    fn add_static(&self, target: &Definition) -> Result<()> {
        self.lock().add(target)
    }
}

fn to_record(target: &Definition) -> GraphicalTargetRecord {
    let target = target.clone();
    GraphicalTargetRecord {
        config: target.config_json(),
        target_id: target.target_id,
        tenant_id: target.tenant_id,
        display_name: target.display_name,
        protocol: target.protocol,
        endpoint: target.endpoint,
        secret: target.secret,
        width: target.width,
        height: target.height,
        is_system: target.is_system,
        is_static: target.is_static,
        ca_secret_ref: target.ca_secret_ref,
        client_cert_secret_ref: target.client_cert_secret_ref,
        client_key_secret_ref: target.client_key_secret_ref,
        created_by: target.created_by,
        created_at: to_epoch(target.created_at),
        updated_by: target.updated_by,
        updated_at: target.updated_at.map(to_epoch),
    }
}

fn from_record(record: GraphicalTargetRecord) -> Definition {
    Definition {
        config: parse_config(&record.config),
        target_id: record.target_id,
        tenant_id: record.tenant_id,
        display_name: record.display_name,
        protocol: record.protocol,
        endpoint: record.endpoint,
        secret: record.secret,
        width: record.width,
        height: record.height,
        is_system: record.is_system,
        is_static: record.is_static,
        ca_secret_ref: record.ca_secret_ref,
        client_cert_secret_ref: record.client_cert_secret_ref,
        client_key_secret_ref: record.client_key_secret_ref,
        created_by: record.created_by,
        created_at: from_epoch(record.created_at),
        updated_by: record.updated_by,
        updated_at: record.updated_at.map(from_epoch),
    }
}

/// Reads a stored `config`. One that is not a JSON object reads as empty: it
/// is protocol metadata, and one bad row must not fail a whole listing.
fn parse_config(text: &str) -> Map<String, Value> {
    match loads(text) {
        Ok(Value::Object(config)) => config,
        _ => Map::new(),
    }
}

fn to_epoch(at: Timestamp) -> f64 {
    at.as_duration().as_secs_f64()
}

/// Reads stored epoch seconds, to the microsecond a double resolves. A value
/// no timestamp can hold reads as the epoch, for the reason
/// [`parse_config`] gives.
fn from_epoch(seconds: f64) -> Timestamp {
    SignedDuration::try_from_secs_f64(seconds)
        .ok()
        .and_then(|since| Timestamp::from_duration(since).ok())
        .map_or(Timestamp::UNIX_EPOCH, to_micros)
}
