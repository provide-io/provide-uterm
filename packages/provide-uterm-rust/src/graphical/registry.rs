// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The registry trait, the rules both implementations share, and the volatile
//! one.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;

use super::model::{now, to_micros};
use super::{Definition, ErrorCode, GraphicalError, Scope};
use crate::controlplane::limits::MAX_GRAPHICAL_TARGETS;

/// Registry result.
type Result<T> = std::result::Result<T, GraphicalError>;

/// Tenant-scoped storage of target definitions. Seeded (static) targets are
/// immutable; runtime ones are not. Safe for concurrent use.
///
/// Returned definitions carry their secrets, which the server needs to attach.
/// Call [`Definition::public_copy`] before one leaves it.
pub trait Registry: Send + Sync {
    /// The target, or `None` when it is absent **or** out of scope.
    ///
    /// # Errors
    ///
    /// When the registry is closed, the scope is invalid, or the backend
    /// fails.
    fn get(&self, scope: &Scope, target_id: &str) -> Result<Option<Definition>>;
    /// Every target in scope, by id. A static target hides a runtime one of
    /// the same id.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    fn list(&self, scope: &Scope) -> Result<Vec<Definition>>;
    /// Adds a runtime target, stamping its creation time.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get), and when the target is out of scope, malformed,
    /// its id is taken, or the registry is full.
    fn create(&self, scope: &Scope, target: &Definition) -> Result<Definition>;
    /// Replaces a runtime target, keeping its creation stamps.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get), and when the old or new target is out of scope,
    /// the new one is malformed, or the old one is absent or static.
    fn update(&self, scope: &Scope, target: &Definition) -> Result<Definition>;
    /// Removes a runtime target.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get), and when the target is out of scope, absent or
    /// static.
    fn delete(&self, scope: &Scope, target_id: &str) -> Result<()>;
    /// Seeds an immutable system target from configuration.
    ///
    /// # Errors
    ///
    /// When the target is malformed or its id was seeded already.
    fn add_static(&self, target: &Definition) -> Result<()>;
}

/// Where creation and update stamps come from.
pub(super) type Clock = dyn Fn() -> Timestamp + Send + Sync;

/// The seeded targets, and the checks made before runtime storage is touched.
#[derive(Default)]
pub(super) struct Overlay {
    targets: BTreeMap<String, Definition>,
    pub(super) closed: bool,
}

impl Overlay {
    pub(super) fn ensure_open(&self, scope: &Scope) -> Result<()> {
        if self.closed {
            return Err(GraphicalError::new(
                ErrorCode::Closed,
                "graphical target registry is closed",
            ));
        }
        if !scope.is_valid() {
            return Err(GraphicalError::forbidden());
        }
        Ok(())
    }

    /// The seeded target, if in scope.
    pub(super) fn get(&self, scope: &Scope, target_id: &str) -> Option<Definition> {
        self.targets
            .get(target_id)
            .filter(|target| scope.permits(&target.tenant_id))
            .cloned()
    }

    /// `runtime` filtered to `scope`, under the seeded targets.
    pub(super) fn merge(
        &self,
        scope: &Scope,
        runtime: impl IntoIterator<Item = Definition>,
    ) -> Vec<Definition> {
        let merged: BTreeMap<_, _> = runtime
            .into_iter()
            .chain(self.targets.values().cloned())
            .filter(|target| scope.permits(&target.tenant_id))
            .map(|target| (target.target_id.clone(), target))
            .collect();
        merged.into_values().collect()
    }

    /// The payload checks `create` and `update` share.
    fn payload(&self, scope: &Scope, target: &Definition) -> Result<Definition> {
        self.ensure_open(scope)?;
        if !scope.permits(&target.tenant_id) {
            return Err(GraphicalError::forbidden());
        }
        let mut target = target.clone();
        target.validate()?;
        Ok(target)
    }

    /// The definition to create, stamped.
    pub(super) fn creating(
        &self,
        scope: &Scope,
        target: &Definition,
        clock: &Clock,
    ) -> Result<Definition> {
        let mut target = self.payload(scope, target)?;
        if self.targets.contains_key(&target.target_id) {
            return Err(GraphicalError::already_exists());
        }
        target.created_at = to_micros(clock());
        Ok(target)
    }

    /// The replacement, before [`restamp`].
    pub(super) fn updating(&self, scope: &Scope, target: &Definition) -> Result<Definition> {
        let target = self.payload(scope, target)?;
        // A seeded target of another tenant's is one the caller cannot find.
        if let Some(seeded) = self.targets.get(&target.target_id) {
            return Err(if scope.permits(&seeded.tenant_id) {
                immutable()
            } else {
                GraphicalError::not_found()
            });
        }
        Ok(target)
    }

    /// Refuses to delete a seeded target. One out of scope is reported as any
    /// other target out of scope is, so its being seeded is not disclosed.
    pub(super) fn ensure_deletable(&self, scope: &Scope, target_id: &str) -> Result<()> {
        match self.targets.get(target_id) {
            None => Ok(()),
            Some(target) if !scope.permits(&target.tenant_id) => Err(GraphicalError::forbidden()),
            Some(_) => Err(immutable()),
        }
    }

    pub(super) fn add(&mut self, target: &Definition) -> Result<()> {
        let mut target = target.clone();
        target.validate()?;
        target.is_system = true;
        if self.targets.contains_key(&target.target_id) {
            return Err(GraphicalError::new(
                ErrorCode::Conflict,
                "duplicate graphical target_id",
            ));
        }
        self.targets.insert(target.target_id.clone(), target);
        Ok(())
    }
}

fn immutable() -> GraphicalError {
    GraphicalError::new(ErrorCode::Immutable, "static graphical target is immutable")
}

/// The stored target a change applies to, checked against the scope by the
/// tenant that owns it rather than the one the caller named.
pub(super) fn owned(scope: &Scope, current: Option<Definition>) -> Result<Definition> {
    let current = current.ok_or(GraphicalError::not_found())?;
    if !scope.permits(&current.tenant_id) {
        return Err(GraphicalError::forbidden());
    }
    Ok(current)
}

/// `next` as the replacement of `current`: creation stamps kept, update time
/// set.
pub(super) fn restamp(mut next: Definition, current: Definition, clock: &Clock) -> Definition {
    next.created_at = current.created_at;
    next.created_by = current.created_by;
    next.updated_at = Some(to_micros(clock()));
    next
}

#[derive(Default)]
struct Targets {
    overlay: Overlay,
    runtime: BTreeMap<String, Definition>,
}

/// A registry that forgets its runtime targets on restart.
pub struct InMemoryRegistry {
    clock: Box<Clock>,
    targets: Mutex<Targets>,
}

impl Default for InMemoryRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(now)
    }

    /// An empty registry with its own source of creation and update stamps.
    #[must_use]
    pub fn with_clock(clock: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            targets: Mutex::default(),
        }
    }

    /// Closes the registry: every scoped operation then fails.
    pub fn close(&self) {
        self.lock().overlay.closed = true;
    }

    fn lock(&self) -> MutexGuard<'_, Targets> {
        self.targets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Registry for InMemoryRegistry {
    fn get(&self, scope: &Scope, target_id: &str) -> Result<Option<Definition>> {
        let targets = self.lock();
        targets.overlay.ensure_open(scope)?;
        Ok(targets.overlay.get(scope, target_id).or_else(|| {
            targets
                .runtime
                .get(target_id)
                .filter(|target| scope.permits(&target.tenant_id))
                .cloned()
        }))
    }

    fn list(&self, scope: &Scope) -> Result<Vec<Definition>> {
        let targets = self.lock();
        targets.overlay.ensure_open(scope)?;
        Ok(targets
            .overlay
            .merge(scope, targets.runtime.values().cloned()))
    }

    fn create(&self, scope: &Scope, target: &Definition) -> Result<Definition> {
        let mut targets = self.lock();
        let target = targets.overlay.creating(scope, target, &self.clock)?;
        if targets.runtime.contains_key(&target.target_id) {
            return Err(GraphicalError::already_exists());
        }
        if u32::try_from(targets.runtime.len()).is_ok_and(|len| len < MAX_GRAPHICAL_TARGETS) {
            targets
                .runtime
                .insert(target.target_id.clone(), target.clone());
            Ok(target)
        } else {
            Err(GraphicalError::full())
        }
    }

    fn update(&self, scope: &Scope, target: &Definition) -> Result<Definition> {
        let mut targets = self.lock();
        let next = targets.overlay.updating(scope, target)?;
        let current = owned(scope, targets.runtime.get(&next.target_id).cloned())?;
        let next = restamp(next, current, &self.clock);
        targets.runtime.insert(next.target_id.clone(), next.clone());
        Ok(next)
    }

    fn delete(&self, scope: &Scope, target_id: &str) -> Result<()> {
        let mut targets = self.lock();
        targets.overlay.ensure_open(scope)?;
        targets.overlay.ensure_deletable(scope, target_id)?;
        owned(scope, targets.runtime.get(target_id).cloned())?;
        targets.runtime.remove(target_id);
        Ok(())
    }

    fn add_static(&self, target: &Definition) -> Result<()> {
        self.lock().overlay.add(target)
    }
}
