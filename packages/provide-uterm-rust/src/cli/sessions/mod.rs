// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sessions a server hosts. Go `cli/registry*.go`; reference
//! `server/registry.py` and `server/runtime.py`.
//!
//! Each session is a [`Connector`](crate::connectors::Connector) that is
//! started on demand and attached to the hub through a
//! [`TermBridge`](crate::bridge::TermBridge), which dials the server's own
//! worker endpoint. A session that could not start rests at `stopped` with the
//! reason in `last_error`; it is not retried until it is started again.
//!
//! The futures of the registry may be dropped at any time, so whatever must
//! not be left half done runs in a task of its own.

mod definition;
mod entry;
mod keeper;
mod lifecycle;
mod observe;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use tokio::sync::watch as signal;

pub use self::definition::{create_definition, update_definition};

use self::definition::ConnectorRules;
use self::entry::{bridge_mode, Entry};
use self::keeper::CaptureKeeper;
use super::{RecorderError, SessionRecorder};
use crate::annotation::PatternDetector;
use crate::capturestate::{login_identity, CaptureRecord, CaptureStateStore};
use crate::connectors::{self, Connector, ConnectorError};
use crate::hub::{SharedClock, TermHub, WorkerEmptyFn};
use crate::recording::{self, Store};
use crate::server::{
    RegistryError, RegistryResult, SessionAnnotation, SessionListItem, SessionListener,
    SessionRegistry, SessionStatus, WatchParams, WebhookManager,
};
use crate::serverauth::{assert_session_egress_allowed, CachingResolver, Resolver, SystemResolver};
use crate::serverconfig::{
    PamConfig, RecordingConfig, SessionDefinition, SessionInputMode, UtermServerConfig, Visibility,
};
use crate::tunnel;

const LOGGER: &str = "uterm.cli.sessions";

/// Most sessions there may ever be, whatever `server.max_sessions` says.
pub const MAX_SESSIONS: usize = 10_000;

/// How long a create waits for a teardown that holds its id. The next login on
/// a terminal takes the id of the one before it, which may still be going.
const RESERVED_ID_WAIT: Duration = Duration::from_secs(15);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No holder leaves its data half-written.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn info(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).info(message);
}

fn warn(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).warn(message);
}

/// Makes a session's connector, not yet started.
type BuildFn = Arc<
    dyn Fn(&SessionDefinition, &Map<String, Value>) -> Result<Arc<dyn Connector>, ConnectorError>
        + Send
        + Sync,
>;

/// What the sessions of a server share with the rest of it.
pub struct SessionParts {
    /// The hub each session attaches to.
    pub hub: TermHub,
    /// The time source.
    pub clock: SharedClock,
    /// Where sessions are recorded; the recording routes read the same store.
    pub recording: Arc<dyn Store>,
    /// Finds what is worth a note in what is recorded.
    pub detector: Option<PatternDetector>,
    /// Where PAM capture sessions are kept, if they are.
    pub capture_state: Option<Arc<CaptureStateStore>>,
    /// The shares of the sessions, which end with them.
    pub tunnels: Option<Arc<dyn tunnel::Store>>,
    /// The webhooks of the sessions, which end with them.
    pub webhooks: Option<Arc<dyn WebhookManager>>,
}

impl std::fmt::Debug for SessionParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionParts").finish_non_exhaustive()
    }
}

/// Where the sessions reach the hub: the server they are part of.
struct HubLink {
    manager_url: String,
    worker_token: Option<String>,
}

#[derive(Default)]
struct Sessions {
    /// In the order they were created.
    entries: IndexMap<String, Arc<Entry>>,
    /// The ids of sessions being created or torn down. Dropping the sender
    /// wakes whoever waits for the id.
    reserved: HashMap<String, signal::Sender<()>>,
}

struct Inner {
    parts: SessionParts,
    recording: RecordingConfig,
    rules: ConnectorRules,
    visibility: Visibility,
    max_sessions: usize,
    resolver: Arc<dyn Resolver>,
    build: BuildFn,
    link: OnceLock<HubLink>,
    listener: OnceLock<Arc<dyn SessionListener>>,
    closed: AtomicBool,
    sessions: Mutex<Sessions>,
}

/// The [`SessionRegistry`] over real connectors.
#[derive(Clone)]
pub struct HostedSessions {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for HostedSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostedSessions")
            .field("sessions", &lock(&self.inner.sessions).entries.len())
            .finish_non_exhaustive()
    }
}

/// An id taken out of circulation until this is dropped.
struct Reservation {
    inner: Arc<Inner>,
    id: String,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        lock(&self.inner.sessions).reserved.remove(&self.id);
    }
}

/// Runs `work` to its end even if the caller goes away.
async fn shielded<T: Send + 'static>(
    work: impl Future<Output = RegistryResult<T>> + Send + 'static,
) -> RegistryResult<T> {
    tokio::spawn(work)
        .await
        .unwrap_or_else(|error| Err(RegistryError::Internal(error.to_string())))
}

/// Runs `work`, which may block, away from the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> RegistryResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| RegistryError::Internal(error.to_string()))
}

impl HostedSessions {
    /// The sessions of `config`, none of them started.
    ///
    /// # Errors
    ///
    /// When a session cannot be recorded: there is no randomness to name its
    /// recording by, or no Tokio runtime is running.
    pub fn new(config: &UtermServerConfig, parts: SessionParts) -> Result<Self, RecorderError> {
        let build: BuildFn = Arc::new(|definition, settings| {
            let (id, name) = (&definition.session_id, &definition.display_name);
            connectors::build(id, name, &definition.connector_type, settings).map(Arc::from)
        });
        let resolver = Arc::new(CachingResolver::new(
            Arc::new(SystemResolver),
            Arc::clone(&parts.clock),
        ));
        Self::with_seams(config, parts, build, resolver)
    }

    fn with_seams(
        config: &UtermServerConfig,
        parts: SessionParts,
        build: BuildFn,
        resolver: Arc<dyn Resolver>,
    ) -> Result<Self, RecorderError> {
        let limit = config.server.max_sessions;
        let limit = limit.map_or(MAX_SESSIONS, |limit| usize::try_from(limit).unwrap_or(0));
        let inner = Inner {
            parts,
            recording: config.recording.clone(),
            rules: ConnectorRules {
                block_private: config.security.block_private_connector_targets,
                capture_socket_mode: config.pam.capture_socket_mode.bits(),
            },
            visibility: config.security.default_session_visibility,
            max_sessions: limit.min(MAX_SESSIONS),
            resolver,
            build,
            link: OnceLock::new(),
            listener: OnceLock::new(),
            closed: AtomicBool::new(false),
            sessions: Mutex::default(),
        };
        let entries = config.sessions.iter().map(|definition| {
            let entry = inner.entry(definition.clone())?;
            Ok((definition.session_id.clone(), Arc::new(entry)))
        });
        let entries = entries.collect::<Result<_, RecorderError>>()?;
        lock(&inner.sessions).entries = entries;
        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    /// Has every session started from now on attach itself to the hub through
    /// the server at `manager_url`, as a worker with `worker_token`. Only the
    /// first call counts.
    pub fn attach_to(&self, manager_url: impl Into<String>, worker_token: Option<String>) {
        let _ = self.inner.link.set(HubLink {
            manager_url: manager_url.into(),
            worker_token,
        });
    }

    /// The hook that removes an ephemeral session some time after its last
    /// browser has left; for the configuration of the hub, which exists before
    /// the sessions do. It does nothing until `sessions` is set.
    #[must_use]
    pub fn removal_hook(sessions: &Arc<OnceLock<WeakSessions>>) -> WorkerEmptyFn {
        let sessions = Arc::clone(sessions);
        Arc::new(move |id| {
            let inner = sessions.get().and_then(|weak| weak.0.upgrade());
            Box::pin(async move {
                if let Some(inner) = inner {
                    inner.browsers_left(&id);
                }
            })
        })
    }

    /// A handle for [`removal_hook`](Self::removal_hook) that does not keep
    /// the sessions alive.
    #[must_use]
    pub fn downgrade(&self) -> WeakSessions {
        WeakSessions(Arc::downgrade(&self.inner))
    }

    /// Starts every session that starts with the server, all at once: one
    /// whose host does not answer holds up no other.
    pub async fn start_auto_start(&self) {
        let entries = self.inner.entries();
        let starting = entries
            .into_iter()
            .filter(|entry| entry.definition().auto_start)
            .map(|entry| {
                let inner = Arc::clone(&self.inner);
                shielded(async move { inner.start(&entry).await })
            });
        futures_util::future::join_all(starting).await;
    }

    /// Whether every session that starts with the server is up and has
    /// attached itself to the hub: whether the server is ready to be asked for
    /// a hijack.
    #[must_use]
    pub fn workers_attached(&self) -> bool {
        let hub = &self.inner.parts.hub;
        let linked = self.inner.link.get().is_some();
        self.inner.entries().iter().all(|entry| {
            let (wanted, running) = entry.with(|state| {
                let running = state.lifecycle == crate::server::SessionLifecycle::Running;
                (state.definition.auto_start, running)
            });
            // The socket alone does not say which mode the session is in.
            let attached = || !linked || hub.has_worker_hello(&entry.id);
            !wanted || (running && attached())
        })
    }

    /// Stops every session for good, writing out their recordings. Call it
    /// once nothing is served any more.
    pub async fn shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        let stopping = self.inner.entries().into_iter().map(|entry| {
            let inner = Arc::clone(&self.inner);
            shielded(async move {
                inner.stop_within_limit(&entry).await;
                Ok(())
            })
        });
        futures_util::future::join_all(stopping).await;
    }

    /// Takes up the PAM capture sessions a restart of the server left, those
    /// whose login still runs. The rest have ended. Call it before
    /// [`start_auto_start`](Self::start_auto_start).
    pub async fn restore_capture_sessions(&self, pam: &PamConfig) {
        let Some(store) = self.inner.parts.capture_state.clone() else {
            return;
        };
        let (inner, pam) = (Arc::clone(&self.inner), pam.clone());
        let restored = blocking(move || {
            store.load_previous();
            if !store.persist() {
                return;
            }
            for record in store.load_live() {
                inner.restore(&store, &pam, record);
            }
        });
        if let Err(error) = restored.await {
            warn(&format!("capture_state_restore_failed error={error}"));
        }
    }
}

/// See [`HostedSessions::downgrade`].
#[derive(Clone)]
pub struct WeakSessions(Weak<Inner>);

impl std::fmt::Debug for WeakSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WeakSessions").finish_non_exhaustive()
    }
}

impl Inner {
    fn entries(&self) -> Vec<Arc<Entry>> {
        lock(&self.sessions).entries.values().cloned().collect()
    }

    fn find(&self, session_id: &str) -> RegistryResult<Arc<Entry>> {
        let sessions = lock(&self.sessions);
        let entry = sessions.entries.get(session_id).cloned();
        entry.ok_or(RegistryError::NotFound)
    }

    fn status(&self, entry: &Entry) -> SessionStatus {
        entry.status(self.recording.enabled_by_default)
    }

    /// A session that is not started, and what records and keeps it.
    fn entry(&self, definition: SessionDefinition) -> Result<Entry, RecorderError> {
        let (id, parts) = (definition.session_id.clone(), &self.parts);
        let recorder = SessionRecorder::new(
            id.clone(),
            Arc::clone(&parts.recording),
            self.recording.clone(),
            parts.detector.as_ref(),
            Arc::clone(&parts.clock),
        )?;
        let kept = parts.capture_state.as_ref();
        let kept = kept.filter(|_| CaptureStateStore::tracks(&definition));
        // A session taken up again goes on under its own recording.
        let (recorder, keeper) = match kept {
            Some(store) => {
                let instance = store.track(definition.clone(), recorder.instance());
                let keeper =
                    CaptureKeeper::new(Arc::clone(store), id.as_str(), Arc::clone(&parts.clock));
                (recorder.with_instance(instance), Some(Arc::new(keeper)))
            }
            None => (recorder, None),
        };
        let enabled = definition.recording_enabled;
        recorder.set_enabled(enabled.unwrap_or(self.recording.enabled_by_default));
        Ok(Entry::new(definition, Some(Arc::new(recorder)), keeper))
    }

    fn restore(&self, store: &CaptureStateStore, pam: &PamConfig, record: CaptureRecord) {
        let id = record.session_id().to_owned();
        let socket = record.definition.connector_config.get("socket_path");
        let socket = socket.and_then(Value::as_str).unwrap_or_default();
        if !keeper::socket_confined(pam, socket) {
            warn(&format!(
                "capture_state_restore_refused session_id={id} reason=socket_not_confined"
            ));
            store.end_record(&record);
        } else if !login_identity(&id).is_some_and(keeper::login_alive) {
            info(&format!("capture_state_login_gone session_id={id}"));
            store.end_record(&record);
        } else if self.adopt(store, record) {
            info(&format!("capture_state_restored session_id={id}"));
        }
    }

    /// Puts a restored session among the others. `false` leaves its record for
    /// the next start: its id is taken, or there is no more room.
    fn adopt(&self, store: &CaptureStateStore, record: CaptureRecord) -> bool {
        let id = record.session_id().to_owned();
        let mut sessions = lock(&self.sessions);
        if sessions.entries.contains_key(&id) || sessions.reserved.contains_key(&id) {
            return false;
        }
        if sessions.entries.len() >= self.max_sessions {
            warn(&format!(
                "capture_state_restore_skipped session_id={id} reason=session_limit"
            ));
            return false;
        }
        let definition = record.definition.clone();
        store.adopt(record);
        match self.entry(definition) {
            Ok(entry) => {
                sessions.entries.insert(id, Arc::new(entry));
                true
            }
            Err(error) => {
                warn(&format!(
                    "capture_state_restore_skipped session_id={id} reason={error}"
                ));
                false
            }
        }
    }

    /// Reserves `id` for a new session, waiting for whoever holds it.
    async fn reserve(self: &Arc<Self>, id: &str) -> RegistryResult<Reservation> {
        let deadline = tokio::time::Instant::now() + RESERVED_ID_WAIT;
        loop {
            let mut released = {
                let mut sessions = lock(&self.sessions);
                self.check_room(&sessions, id)?;
                if let Some(holder) = sessions.reserved.get(id) {
                    holder.subscribe()
                } else {
                    let (holder, _) = signal::channel(());
                    sessions.reserved.insert(id.to_owned(), holder);
                    return Ok(Reservation {
                        inner: Arc::clone(self),
                        id: id.to_owned(),
                    });
                }
            };
            // Ends with an error, which is the sender going.
            let gone = released.changed();
            if tokio::time::timeout_at(deadline, gone).await.is_err() {
                return Err(RegistryError::Conflict(format!(
                    "session is being deleted: {id}"
                )));
            }
        }
    }

    fn check_room(&self, sessions: &Sessions, id: &str) -> RegistryResult<()> {
        if sessions.entries.contains_key(id) {
            return Err(RegistryError::Conflict(format!(
                "session already exists: {id}"
            )));
        }
        if sessions.entries.len() >= self.max_sessions {
            return Err(RegistryError::Conflict(format!(
                "session limit reached: max_sessions={}",
                self.max_sessions
            )));
        }
        Ok(())
    }

    async fn check_egress(&self, definition: &SessionDefinition) -> RegistryResult<()> {
        let (kind, config) = (&definition.connector_type, &definition.connector_config);
        assert_session_egress_allowed(kind, config, self.rules.block_private, &*self.resolver)
            .await
            .map_err(|error| RegistryError::EgressBlocked(error.to_string()))
    }

    async fn create(
        self: &Arc<Self>,
        payload: Map<String, Value>,
        check_target: bool,
    ) -> RegistryResult<SessionStatus> {
        let known = connectors::registered_types();
        let definition = create_definition(&payload, self.visibility, &known)?;
        if check_target {
            self.check_egress(&definition).await?;
        }
        let inner = Arc::clone(self);
        shielded(async move { inner.insert(definition).await }).await
    }

    async fn insert(
        self: Arc<Self>,
        definition: SessionDefinition,
    ) -> RegistryResult<SessionStatus> {
        let id = definition.session_id.clone();
        let reservation = self.reserve(&id).await?;
        // A recording left under this id is another session's: it is put away
        // before this one can be asked for its own.
        let (store, retired) = (Arc::clone(&self.parts.recording), id.clone());
        blocking(move || recording::retire(&*store, &retired))
            .await?
            .map_err(|error| RegistryError::Internal(error.to_string()))?;
        let auto_start = definition.auto_start;
        let entry = {
            let mut sessions = lock(&self.sessions);
            self.check_room(&sessions, &id)?;
            let entry = self
                .entry(definition)
                .map_err(|error| RegistryError::Internal(error.to_string()))?;
            let entry = Arc::new(entry);
            sessions.entries.insert(id, Arc::clone(&entry));
            entry
        };
        if let Some(listener) = self.listener.get() {
            listener.created(&entry.id);
        }
        drop(reservation);
        self.write_definition(&entry).await;
        if auto_start {
            return self.start(&entry).await;
        }
        Ok(self.status(&entry))
    }

    /// Has a kept session's file say what its definition now is.
    async fn write_definition(&self, entry: &Entry) {
        let (Some(_), Some(store)) = (&entry.keeper, &self.parts.capture_state) else {
            return;
        };
        let (store, definition) = (Arc::clone(store), entry.definition());
        // A failure is logged by the store, and costs a restart the session.
        let _ = blocking(move || {
            store.set_definition(definition.as_ref().clone());
            store.flush(&definition.session_id);
        })
        .await;
    }

    async fn update(
        &self,
        entry: &Entry,
        changes: &Map<String, Value>,
    ) -> RegistryResult<SessionStatus> {
        let _edit = entry.edit.lock().await;
        let before = entry.definition();
        let Some(after) = update_definition(&before, changes)? else {
            return Ok(self.status(entry));
        };
        self.check_egress(&after).await?;
        let connector = entry.connector();
        let connector = connector.filter(|_| changes.contains_key("connector_config"));
        let mut owes_restart = None;
        if let Some(connector) = connector {
            // Tried out while the old one is still there: once stored, a
            // configuration no connector takes would fail the next start.
            let settings = definition::connector_settings(&after, self.rules);
            let applied = (self.build)(&after, &settings)
                .and_then(|_| connector.reconfigure(&settings))
                .map_err(|error| {
                    let error = entry::presentable(&error.to_string());
                    RegistryError::Invalid(format!("connector_config rejected: {error}"))
                })?;
            // It was given all of the configuration: nothing earlier is owed.
            owes_restart = Some(!applied);
        }
        let mode = after.input_mode;
        let recorded = after.recording_enabled;
        // Also when nothing changes, as in `set_mode`.
        if changes.contains_key("input_mode") {
            self.apply_mode(entry, mode).await;
        }
        entry.with(|state| {
            state.definition = Arc::new(after);
            if let Some(owed) = owes_restart.filter(|_| state.runtime.is_some()) {
                state.config_pending_restart = owed;
            }
        });
        self.tell_changed(&entry.id);
        if let Some(recorder) = &entry.recorder {
            recorder.set_enabled(recorded.unwrap_or(self.recording.enabled_by_default));
        }
        self.write_definition(entry).await;
        Ok(self.status(entry))
    }

    fn tell_changed(&self, session_id: &str) {
        if let Some(listener) = self.listener.get() {
            listener.changed(session_id);
        }
    }

    /// Tells the connector and the hub who may type. The hub holds a copy of
    /// its own, which decides about hijacks: it is changed here and not over
    /// the session's connection, so that a hijack right after sees it.
    async fn apply_mode(&self, entry: &Entry, mode: SessionInputMode) {
        let hub = &self.parts.hub;
        let failed = |error: &dyn std::fmt::Display| {
            warn(&format!(
                "session_mode_not_applied session_id={} error={error}",
                entry.id
            ));
        };
        if mode == SessionInputMode::Open {
            // Where everybody may type nobody holds the session.
            if let Err(error) = hub.force_release_hijack(&entry.id).await {
                failed(&error);
            }
        }
        if let Some(connector) = entry.connector() {
            if let Err(error) = connector.set_mode(mode.as_str()) {
                failed(&error);
            }
        }
        match hub.set_input_mode(&entry.id, bridge_mode(mode)).await {
            // A session that is not attached says its mode when it is.
            Ok(()) | Err(crate::hub::InputModeDenied::NotFound) => {}
            Err(error) => failed(&error),
        }
    }

    async fn set_mode(&self, entry: &Entry, mode: &str) -> RegistryResult<SessionStatus> {
        let mode = Map::from_iter([("input_mode".to_owned(), Value::from(mode))]);
        {
            let _edit = entry.edit.lock().await;
            let before = entry.definition();
            let Some(after) = update_definition(&before, &mode)? else {
                return Ok(self.status(entry));
            };
            // Also when nothing changes: `open` always ends a hijack.
            self.apply_mode(entry, after.input_mode).await;
            entry.with(|state| state.definition = Arc::new(after));
        }
        self.write_definition(entry).await;
        Ok(self.status(entry))
    }
}

#[async_trait]
impl SessionRegistry for HostedSessions {
    async fn definition(&self, session_id: &str) -> Option<Arc<SessionDefinition>> {
        self.inner.find(session_id).ok().map(|e| e.definition())
    }

    async fn list(&self) -> Vec<SessionListItem> {
        let entries = self.inner.entries();
        let item = |entry: &Arc<Entry>| SessionListItem {
            status: self.inner.status(entry),
            definition: entry.definition(),
        };
        entries.iter().map(item).collect()
    }

    fn listen(&self, listener: Arc<dyn SessionListener>) {
        let _ = self.inner.listener.set(listener);
    }

    async fn count(&self) -> usize {
        lock(&self.inner.sessions).entries.len()
    }

    async fn status(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        let entry = self.inner.find(session_id)?;
        Ok(self.inner.status(&entry))
    }

    async fn create(&self, payload: Map<String, Value>) -> RegistryResult<SessionStatus> {
        self.inner.create(payload, true).await
    }

    async fn create_internal(&self, payload: Map<String, Value>) -> RegistryResult<SessionStatus> {
        self.inner.create(payload, false).await
    }

    async fn update(
        &self,
        session_id: &str,
        changes: Map<String, Value>,
    ) -> RegistryResult<SessionStatus> {
        let (inner, entry) = (Arc::clone(&self.inner), self.inner.find(session_id)?);
        shielded(async move { inner.update(&entry, &changes).await }).await
    }

    async fn delete(&self, session_id: &str) -> RegistryResult<()> {
        self.inner.delete(session_id, None).await
    }

    async fn start(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        let (inner, entry) = (Arc::clone(&self.inner), self.inner.find(session_id)?);
        shielded(async move { inner.start(&entry).await }).await
    }

    async fn stop(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        let (inner, entry) = (Arc::clone(&self.inner), self.inner.find(session_id)?);
        shielded(async move { inner.stop(&entry).await }).await
    }

    async fn restart(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        let (inner, entry) = (Arc::clone(&self.inner), self.inner.find(session_id)?);
        shielded(async move {
            inner.stop(&entry).await?;
            inner.start(&entry).await
        })
        .await
    }

    async fn set_mode(&self, session_id: &str, mode: &str) -> RegistryResult<SessionStatus> {
        let (inner, entry) = (Arc::clone(&self.inner), self.inner.find(session_id)?);
        let mode = mode.to_owned();
        shielded(async move { inner.set_mode(&entry, &mode).await }).await
    }

    async fn clear(&self, session_id: &str) -> RegistryResult<SessionStatus> {
        let entry = self.inner.find(session_id)?;
        Ok(self.inner.clear(&entry))
    }

    async fn analyze(&self, session_id: &str) -> RegistryResult<Map<String, Value>> {
        let entry = self.inner.find(session_id)?;
        Ok(observe::analyze(&entry))
    }

    async fn last_snapshot(&self, session_id: &str) -> RegistryResult<Option<Map<String, Value>>> {
        let entry = self.inner.find(session_id)?;
        self.inner.last_snapshot(&entry).await
    }

    async fn events(
        &self,
        session_id: &str,
        limit: usize,
    ) -> RegistryResult<Vec<Map<String, Value>>> {
        self.inner.find(session_id)?;
        let events = self.inner.parts.hub.get_recent_events(session_id, limit);
        Ok(events.into_iter().map(Arc::unwrap_or_clone).collect())
    }

    async fn watch_events(
        &self,
        session_id: &str,
        params: WatchParams,
    ) -> RegistryResult<Map<String, Value>> {
        self.inner.find(session_id)?;
        self.inner.watch_events(session_id, params).await
    }

    async fn flush_recording(&self, session_id: &str) -> RegistryResult<()> {
        let recorder = self.inner.find(session_id)?.recorder.clone();
        let Some(recorder) = recorder else {
            return Ok(());
        };
        let flushed = recorder.flush().await;
        flushed.map_err(|error| RegistryError::Internal(error.to_string()))
    }

    async fn set_tunnel_connected(&self, session_id: &str, connected: bool) -> RegistryResult<()> {
        // A tunnel may outlive its session, or have none.
        if let Ok(entry) = self.inner.find(session_id) {
            entry.set_agent(connected, self.inner.parts.clock.wall());
        }
        Ok(())
    }

    async fn annotate(
        &self,
        session_id: &str,
        annotation: SessionAnnotation,
    ) -> RegistryResult<(f64, u64)> {
        let entry = self.inner.find(session_id)?;
        self.inner.annotate(&entry, &annotation)
    }
}
