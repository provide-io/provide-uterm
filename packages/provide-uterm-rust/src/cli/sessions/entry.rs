// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One session of the registry: its definition and what runs for it.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, LazyLock, Mutex};

use tokio_util::sync::CancellationToken;

use super::keeper::CaptureKeeper;
use super::lock;
use super::worker::SessionWorker;
use crate::bridge::{InputMode, TermBridge};
use crate::cli::SessionRecorder;
use crate::connectors::Connector;
use crate::redaction::{default_rules, RedactionRule, StreamRedactor};
use crate::server::{SessionLifecycle, SessionStatus};
use crate::serverconfig::{SessionDefinition, SessionInputMode};

/// Longest error text a session reports.
const MAX_ERROR_CHARS: usize = 1000;

/// The mode in the bridge's terms.
pub(super) fn bridge_mode(mode: SessionInputMode) -> InputMode {
    match mode {
        SessionInputMode::Open => InputMode::Open,
        SessionInputMode::Hijack => InputMode::Hijack,
    }
}

/// `error` as a client may see it: an error can quote what a connector was
/// given, such as a URL with credentials.
pub(super) fn presentable(error: &str) -> String {
    static REDACTOR: LazyLock<Option<StreamRedactor>> = LazyLock::new(|| {
        let mut rules = vec![RedactionRule::new(r"://[^/\s]*@", "://")];
        rules.extend(default_rules());
        StreamRedactor::new(&rules).ok()
    });
    let short: String = error.chars().take(MAX_ERROR_CHARS).collect();
    REDACTOR.as_ref().map_or_else(
        || "the session failed".to_owned(),
        |redactor| redactor.redact(&short),
    )
}

/// What runs for a session that was started.
pub(super) struct Runtime {
    pub(super) connector: Arc<dyn Connector>,
    /// None while the registry has no server to attach to.
    pub(super) link: Option<Link>,
}

/// A session's attachment to the hub.
pub(super) struct Link {
    pub(super) bridge: TermBridge,
    pub(super) worker: Arc<SessionWorker>,
    /// The mode the bridge announces whenever it connects.
    pub(super) mode: InputMode,
}

/// The connection to the hub that is not there.
#[derive(Clone)]
pub(super) struct HubAway {
    /// Why it ended.
    pub(super) error: String,
    /// Another is being tried right now.
    pub(super) tried: bool,
}

/// What changes about a session. Never locked across an await.
pub(super) struct State {
    pub(super) definition: Arc<SessionDefinition>,
    pub(super) lifecycle: SessionLifecycle,
    pub(super) runtime: Option<Runtime>,
    /// The agent of a tunnel serves the session, in place of a connector.
    pub(super) has_agent: bool,
    pub(super) stopped_at: Option<f64>,
    pub(super) last_error: Option<String>,
    /// The session has no connection to the hub, and makes another.
    pub(super) hub_away: Option<HubAway>,
    pub(super) config_pending_restart: bool,
    /// Ends the start in progress, the waits between its tries included.
    pub(super) starting: Option<CancellationToken>,
    /// The session was deleted: nothing may run for it any more.
    pub(super) removed: bool,
}

impl State {
    /// Whether the session is tried, or waits for the next try.
    pub(super) fn is_starting(&self) -> bool {
        let starting = self.starting.as_ref();
        !self.removed && starting.is_some_and(|cancel| !cancel.is_cancelled())
    }
}

/// One session.
pub(super) struct Entry {
    pub(super) id: String,
    /// Held across a whole start or stop.
    pub(super) turn: Arc<tokio::sync::Mutex<()>>,
    /// Held across a whole change of the definition.
    pub(super) edit: tokio::sync::Mutex<()>,
    pub(super) recorder: Option<Arc<SessionRecorder>>,
    pub(super) keeper: Option<Arc<CaptureKeeper>>,
    /// Counts how often the last browser left.
    pub(super) emptied: AtomicU64,
    state: Mutex<State>,
}

impl Entry {
    pub(super) fn new(
        definition: SessionDefinition,
        recorder: Option<Arc<SessionRecorder>>,
        keeper: Option<Arc<CaptureKeeper>>,
    ) -> Self {
        Self {
            id: definition.session_id.clone(),
            turn: Arc::default(),
            edit: tokio::sync::Mutex::default(),
            recorder,
            keeper,
            emptied: AtomicU64::new(0),
            state: Mutex::new(State {
                definition: Arc::new(definition),
                lifecycle: SessionLifecycle::Stopped,
                runtime: None,
                has_agent: false,
                stopped_at: None,
                last_error: None,
                hub_away: None,
                config_pending_restart: false,
                starting: None,
                removed: false,
            }),
        }
    }

    pub(super) fn with<T>(&self, act: impl FnOnce(&mut State) -> T) -> T {
        act(&mut lock(&self.state))
    }

    pub(super) fn definition(&self) -> Arc<SessionDefinition> {
        self.with(|state| Arc::clone(&state.definition))
    }

    pub(super) fn connector(&self) -> Option<Arc<dyn Connector>> {
        self.with(|state| state.runtime.as_ref().map(|r| Arc::clone(&r.connector)))
    }

    /// Notes at `now` that the agent of the session's tunnel came or went. A
    /// connector that is up as well keeps the session running.
    pub(super) fn set_agent(&self, connected: bool, now: f64) {
        let has_connector = self.connector().is_some_and(|c| c.is_connected());
        self.with(|state| {
            state.has_agent = connected;
            if connected {
                state.lifecycle = SessionLifecycle::Running;
                state.last_error = None;
                state.stopped_at = None;
            } else if !has_connector {
                state.lifecycle = SessionLifecycle::Stopped;
                state.stopped_at = Some(now);
            }
        });
    }

    /// The session as clients see it; it is recorded by default if `recorded`.
    pub(super) fn status(&self, recorded: bool) -> SessionStatus {
        let (mut status, away) = self.with(|state| {
            let definition = &state.definition;
            let recorded = definition.recording_enabled.unwrap_or(recorded);
            let running = state.lifecycle == SessionLifecycle::Running;
            let away = state.hub_away.as_ref();
            let away = away.filter(|_| running && !state.has_agent);
            let status = SessionStatus {
                session_id: definition.session_id.clone(),
                display_name: definition.display_name.clone(),
                created_at: definition.created_at.to_string(),
                connector_type: definition.connector_type.clone(),
                lifecycle_state: match away {
                    Some(away) if away.tried => SessionLifecycle::Starting,
                    Some(_) => SessionLifecycle::Error,
                    None => state.lifecycle,
                },
                input_mode: definition.input_mode.as_str().to_owned(),
                connected: state.has_agent,
                auto_start: definition.auto_start,
                tags: definition.tags.clone(),
                recording_enabled: recorded,
                recording_available: recorded && self.recorder.is_some(),
                owner: definition.owner.clone(),
                tenant_id: definition.tenant_id.clone(),
                visibility: definition.visibility.as_str().to_owned(),
                stopped_at: state.stopped_at,
                last_error: match away {
                    Some(away) => Some(away.error.clone()),
                    None => state.last_error.clone(),
                },
                config_pending_restart: state.config_pending_restart,
            };
            (status, away.is_some())
        });
        // Asked without the lock: a connector has locks of its own.
        status.connected |= !away && self.connector().is_some_and(|c| c.is_connected());
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_shown_short_and_without_credentials() {
        let shown = presentable("bad url https://user:hunter2secret@host/ password=hunter2secret");
        assert!(!shown.contains("hunter2secret"), "{shown}");
        assert_eq!(
            presentable(&"\u{e9}".repeat(5000)).chars().count(),
            MAX_ERROR_CHARS
        );
        assert_eq!(presentable("connection refused"), "connection refused");
    }
}
