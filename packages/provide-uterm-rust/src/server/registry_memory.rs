// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A registry without connectors, for tests.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use async_trait::async_trait;
use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::models::{
    SessionAnnotation, SessionLifecycle, SessionListItem, SessionStatus, WatchParams,
};
use super::registry::{RegistryError, RegistryResult, SessionListener, SessionRegistry};
use crate::pycompat::str_repr;
use crate::serverconfig::{ConfigValue, ConnectorTypes, SessionDefinition};

struct Entry {
    definition: Arc<SessionDefinition>,
    lifecycle: SessionLifecycle,
    stopped_at: Option<f64>,
    snapshot: Option<Map<String, Value>>,
    events: Vec<Map<String, Value>>,
}

/// Most sessions kept.
const MAX_SESSIONS: usize = 10_000;

/// Sessions that exist in name only: starting one just marks it running. For
/// tests and for trying the server out without the `cli` module.
///
/// Every call is recorded as `verb session_id` ([`MemoryRegistry::calls`]), and
/// a failure can be queued for the next one ([`MemoryRegistry::fail_next`]).
#[derive(Default)]
pub struct MemoryRegistry {
    sessions: Mutex<IndexMap<String, Entry>>,
    failure: Mutex<Option<RegistryError>>,
    calls: Mutex<Vec<String>>,
    listener: OnceLock<Arc<dyn SessionListener>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl std::fmt::Debug for MemoryRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryRegistry").finish_non_exhaustive()
    }
}

impl MemoryRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a session, replacing one with its id.
    pub fn insert(&self, definition: SessionDefinition) {
        let entry = Entry {
            definition: Arc::new(definition),
            lifecycle: SessionLifecycle::Stopped,
            stopped_at: None,
            snapshot: None,
            events: Vec::new(),
        };
        let id = entry.definition.session_id.clone();
        lock(&self.sessions).insert(id.clone(), entry);
        self.tell(|listener| listener.created(&id));
    }

    fn tell(&self, what: impl FnOnce(&dyn SessionListener)) {
        if let Some(listener) = self.listener.get() {
            what(&**listener);
        }
    }

    /// Sets what [`SessionRegistry::last_snapshot`] and
    /// [`SessionRegistry::analyze`] return for a session.
    pub fn set_snapshot(&self, session_id: &str, snapshot: Map<String, Value>) {
        if let Some(entry) = lock(&self.sessions).get_mut(session_id) {
            entry.snapshot = Some(snapshot);
        }
    }

    /// Adds to what [`SessionRegistry::events`] returns for a session.
    pub fn push_event(&self, session_id: &str, event: Map<String, Value>) {
        if let Some(entry) = lock(&self.sessions).get_mut(session_id) {
            entry.events.push(event);
        }
    }

    /// Sets when a session stopped.
    pub fn set_stopped_at(&self, session_id: &str, at: f64) {
        if let Some(entry) = lock(&self.sessions).get_mut(session_id) {
            entry.stopped_at = Some(at);
        }
    }

    /// Sets the state a session is in.
    pub fn set_lifecycle(&self, session_id: &str, lifecycle: SessionLifecycle) {
        if let Some(entry) = lock(&self.sessions).get_mut(session_id) {
            entry.lifecycle = lifecycle;
        }
    }

    /// Makes the next fallible call fail.
    pub fn fail_next(&self, error: RegistryError) {
        *lock(&self.failure) = Some(error);
    }

    /// The fallible calls so far, such as `start demo`.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    fn called(&self, verb: &str, session_id: &str) -> RegistryResult<()> {
        lock(&self.calls).push(format!("{verb} {session_id}"));
        lock(&self.failure).take().map_or(Ok(()), Err)
    }

    fn with<T>(&self, session_id: &str, read: impl FnOnce(&mut Entry) -> T) -> RegistryResult<T> {
        let mut sessions = lock(&self.sessions);
        let entry = sessions.get_mut(session_id);
        entry.map(read).ok_or(RegistryError::NotFound)
    }

    fn move_to(
        &self,
        verb: &str,
        session_id: &str,
        lifecycle: SessionLifecycle,
    ) -> RegistryResult<SessionStatus> {
        self.called(verb, session_id)?;
        self.with(session_id, |entry| {
            entry.lifecycle = lifecycle;
            describe(entry)
        })
    }

    fn change(
        &self,
        session_id: &str,
        changes: Map<String, Value>,
    ) -> RegistryResult<SessionStatus> {
        self.with(session_id, |entry| {
            let ConfigValue::Table(mut table) = entry.definition.to_value() else {
                return Err(RegistryError::Internal("no table".to_owned()));
            };
            for (key, value) in changes {
                table.insert(key, ConfigValue::from(&value));
            }
            entry.definition = Arc::new(parse(&ConfigValue::Table(table))?);
            Ok(describe(entry))
        })?
    }
}

fn parse(document: &ConfigValue) -> RegistryResult<SessionDefinition> {
    SessionDefinition::from_value(document, &ConnectorTypes::default())
        .map_err(|error| RegistryError::Invalid(error.to_string()))
}

fn describe(entry: &mut Entry) -> SessionStatus {
    let definition = &entry.definition;
    SessionStatus {
        session_id: definition.session_id.clone(),
        display_name: definition.display_name.clone(),
        created_at: definition.created_at.to_string(),
        connector_type: definition.connector_type.clone(),
        lifecycle_state: entry.lifecycle,
        input_mode: definition.input_mode.as_str().to_owned(),
        connected: entry.lifecycle == SessionLifecycle::Running,
        auto_start: definition.auto_start,
        tags: definition.tags.clone(),
        recording_enabled: definition.recording_enabled.unwrap_or(false),
        recording_available: false,
        owner: definition.owner.clone(),
        tenant_id: definition.tenant_id.clone(),
        visibility: definition.visibility.as_str().to_owned(),
        stopped_at: entry.stopped_at,
        last_error: None,
        config_pending_restart: false,
    }
}

#[async_trait]
impl SessionRegistry for MemoryRegistry {
    async fn definition(&self, session_id: &str) -> Option<Arc<SessionDefinition>> {
        let sessions = lock(&self.sessions);
        let entry = sessions.get(session_id);
        entry.map(|entry| Arc::clone(&entry.definition))
    }

    async fn list(&self) -> Vec<SessionListItem> {
        let mut sessions = lock(&self.sessions);
        let item = |entry: &mut Entry| SessionListItem {
            status: describe(entry),
            definition: Arc::clone(&entry.definition),
        };
        sessions.values_mut().map(item).collect()
    }

    fn listen(&self, listener: Arc<dyn SessionListener>) {
        let _ = self.listener.set(listener);
    }

    async fn status(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        self.called("status", session_id)?;
        self.with(session_id, describe)
    }

    async fn create(&self, payload: Map<String, Value>) -> RegistryResult<SessionStatus> {
        let kind = payload.get("connector_type").and_then(Value::as_str);
        let kind = kind.map(str::to_owned);
        let definition = parse(&ConfigValue::from(&Value::Object(payload)))?;
        // A configuration may have blanks around it, a request may not.
        if let Some(kind) = kind.filter(|kind| *kind != definition.connector_type) {
            let refused = format!("no such connector_type: {}", str_repr(&kind));
            return Err(RegistryError::Invalid(refused));
        }
        let id = definition.session_id.clone();
        self.called("create", &id)?;
        {
            let sessions = lock(&self.sessions);
            if sessions.contains_key(&id) {
                return Err(RegistryError::Conflict(format!(
                    "session already exists: {id}"
                )));
            }
            if sessions.len() >= MAX_SESSIONS {
                return Err(RegistryError::Conflict("too many sessions".to_owned()));
            }
        }
        self.insert(definition);
        self.with(&id, describe)
    }

    async fn create_internal(&self, payload: Map<String, Value>) -> RegistryResult<SessionStatus> {
        self.create(payload).await
    }

    async fn update(
        &self,
        session_id: &str,
        changes: Map<String, Value>,
    ) -> RegistryResult<SessionStatus> {
        self.called("update", session_id)?;
        let changed = self.change(session_id, changes);
        self.tell(|listener| listener.changed(session_id));
        changed
    }

    async fn delete(&self, session_id: &str) -> RegistryResult<()> {
        self.called("delete", session_id)?;
        lock(&self.sessions).shift_remove(session_id);
        self.tell(|listener| listener.changed(session_id));
        Ok(())
    }

    async fn start(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        self.move_to("start", session_id, SessionLifecycle::Running)
    }

    async fn stop(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        self.move_to("stop", session_id, SessionLifecycle::Stopped)
    }

    async fn restart(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        self.move_to("restart", session_id, SessionLifecycle::Running)
    }

    async fn set_mode(&self, session_id: &str, mode: &str) -> RegistryResult<SessionStatus> {
        self.called("set_mode", session_id)?;
        let mode = Map::from_iter([("input_mode".to_owned(), Value::from(mode))]);
        self.change(session_id, mode)
    }

    async fn clear(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        self.called("clear", session_id)?;
        self.with(session_id, describe)
    }

    async fn analyze(&self, session_id: &str) -> RegistryResult<Map<String, Value>> {
        self.called("analyze", session_id)?;
        self.with(session_id, |entry| {
            entry.snapshot.clone().unwrap_or_default()
        })
    }

    async fn last_snapshot(&self, session_id: &str) -> RegistryResult<Option<Map<String, Value>>> {
        self.called("last_snapshot", session_id)?;
        self.with(session_id, |entry| entry.snapshot.clone())
    }

    async fn events(
        &self,
        session_id: &str,
        limit: usize,
    ) -> RegistryResult<Vec<Map<String, Value>>> {
        self.called("events", session_id)?;
        self.with(session_id, |entry| {
            let skip = entry.events.len().saturating_sub(limit);
            entry.events.iter().skip(skip).cloned().collect()
        })
    }

    /// It keeps no hub to ask for a policy, and answers with what it was given.
    async fn watch_events(
        &self,
        session_id: &str,
        params: WatchParams,
    ) -> RegistryResult<Map<String, Value>> {
        let events = self.events(session_id, params.max_events).await?;
        let events = events.into_iter().map(Value::Object).collect();
        Ok(Map::from_iter([(
            "events".to_owned(),
            Value::Array(events),
        )]))
    }

    async fn flush_recording(&self, session_id: &str) -> RegistryResult<()> {
        self.called("flush_recording", session_id)
    }

    async fn set_tunnel_connected(&self, session_id: &str, connected: bool) -> RegistryResult<()> {
        self.called("set_tunnel_connected", session_id)?;
        let lifecycle = if connected {
            SessionLifecycle::Running
        } else {
            SessionLifecycle::Stopped
        };
        // A tunnel may have no session.
        let _ = self.with(session_id, |entry| entry.lifecycle = lifecycle);
        Ok(())
    }

    async fn annotate(
        &self,
        session_id: &str,
        annotation: SessionAnnotation,
    ) -> RegistryResult<(f64, u64)> {
        self.called("annotate", session_id)?;
        self.with(session_id, |entry| {
            entry.events.push(annotation.data());
            (0.0, u64::try_from(entry.events.len()).unwrap_or(u64::MAX))
        })
    }
}
