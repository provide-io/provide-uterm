// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starting a session, again and again until its other side is there.
//! Reference `HostedSessionRuntime._run`.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

use super::entry::{presentable, Entry, Runtime};
use super::lifecycle::take_down;
use super::{definition, warn, Inner};
use crate::connectors::{Connector, ConnectorError};
use crate::server::{RegistryError, RegistryResult, SessionLifecycle, SessionStatus};
use crate::serverconfig::SessionDefinition;

/// How long a session waits before each further try, be it for what it is
/// connected to or for the hub. The last one repeats.
pub(super) const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// Why there is no connector after a try.
enum Failure {
    /// The session was stopped or deleted meanwhile.
    Cancelled,
    /// Another try would fail as well.
    ForGood(String),
    /// The other side may come.
    ForNow(String),
}

impl From<ConnectorError> for Failure {
    fn from(error: ConnectorError) -> Self {
        let text = error.to_string();
        if error.is_permanent() {
            Self::ForGood(text)
        } else {
            Self::ForNow(text)
        }
    }
}

impl Inner {
    /// Has a session started, unless it is up or being started, and answers
    /// at once: one whose other side does not answer holds up nobody. What an
    /// earlier start left behind, whose upstream has ended, is taken down
    /// first: its bridge served a terminal that is no more.
    pub(super) async fn start(
        self: &Arc<Self>,
        entry: &Arc<Entry>,
    ) -> RegistryResult<SessionStatus> {
        if entry.with(|state| state.is_starting()) {
            return Ok(self.status(entry));
        }
        let turn = Arc::clone(&entry.turn).lock_owned().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(RegistryError::Conflict("the server is stopping".to_owned()));
        }
        if entry.connector().is_some_and(|c| c.is_connected()) {
            self.reattach(entry).await;
            return Ok(self.status(entry));
        }
        let left_over = entry.with(|state| {
            if state.removed {
                return Err(RegistryError::NotFound);
            }
            if state.is_starting() {
                return Ok(None);
            }
            let cancel = CancellationToken::new();
            state.lifecycle = SessionLifecycle::Starting;
            state.last_error = None;
            state.hub_away = None;
            state.stopped_at = None;
            state.starting = Some(cancel.clone());
            Ok(Some((cancel, state.runtime.take())))
        })?;
        if let Some((cancel, left_over)) = left_over {
            self.keep_trying(entry, cancel, left_over, turn);
        }
        Ok(self.status(entry))
    }

    /// Tries to start the session until it is up, will never be, or `cancel`
    /// says that it need not be. `turn` is the session's, for the first try.
    fn keep_trying(
        self: &Arc<Self>,
        entry: &Arc<Entry>,
        cancel: CancellationToken,
        left_over: Option<Runtime>,
        turn: OwnedMutexGuard<()>,
    ) {
        let (inner, entry) = (Arc::downgrade(self), Arc::downgrade(entry));
        tokio::spawn(async move {
            let (mut left_over, mut turn) = (left_over, Some(turn));
            let [.., last] = RETRY_DELAYS;
            for delay in RETRY_DELAYS.into_iter().chain(std::iter::repeat(last)) {
                let (Some(inner), Some(entry)) = (inner.upgrade(), entry.upgrade()) else {
                    return;
                };
                let held = match turn.take() {
                    Some(turn) => turn,
                    None => Arc::clone(&entry.turn).lock_owned().await,
                };
                if let Some(runtime) = left_over.take() {
                    take_down(&entry, runtime).await;
                }
                if cancel.is_cancelled() || !inner.attempt(&entry, &cancel).await {
                    return;
                }
                drop((held, entry, inner));
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(delay) => {}
                }
            }
        });
    }

    /// Tries once to start the session, as it is now defined. Returns whether
    /// to try again. Call it in the session's turn.
    async fn attempt(self: &Arc<Self>, entry: &Arc<Entry>, cancel: &CancellationToken) -> bool {
        let definition = entry.with(|state| {
            state.lifecycle = SessionLifecycle::Starting;
            state.config_pending_restart = false;
            Arc::clone(&state.definition)
        });
        let started = self.bring_up(entry, &definition, cancel).await;
        let mut unwanted = None;
        let again = entry.with(|state| {
            let failure = if state.removed || cancel.is_cancelled() {
                unwanted = started.ok();
                Failure::Cancelled
            } else {
                match started {
                    Ok(runtime) => {
                        state.starting = None;
                        state.lifecycle = SessionLifecycle::Running;
                        state.last_error = None;
                        // Changed while it was dialing.
                        state.config_pending_restart =
                            state.definition.connector_config != definition.connector_config;
                        state.runtime = Some(runtime);
                        return false;
                    }
                    Err(failure) => failure,
                }
            };
            let again = match failure {
                Failure::Cancelled => false,
                Failure::ForGood(error) => {
                    let error = presentable(&error);
                    let id = &entry.id;
                    warn(&format!(
                        "hosted_session_runtime_permanent_failure session_id={id} error={error}"
                    ));
                    state.last_error = Some(error);
                    false
                }
                Failure::ForNow(error) => {
                    let error = presentable(&error);
                    let id = &entry.id;
                    warn(&format!(
                        "hosted_session_runtime_failed session_id={id} error={error}"
                    ));
                    state.last_error = Some(error);
                    true
                }
            };
            if again {
                state.lifecycle = SessionLifecycle::Error;
            } else {
                state.starting = None;
                state.lifecycle = SessionLifecycle::Stopped;
                state.stopped_at = Some(self.parts.clock.wall());
            }
            again
        });
        if let Some(runtime) = unwanted {
            take_down(entry, runtime).await;
        }
        if let Some(connector) = entry.connector() {
            self.watch_upstream(entry, &connector);
            let mode = entry.definition().input_mode;
            if mode != definition.input_mode {
                // Changed as well, and nobody could be told. A definition's
                // mode is one of the two there are.
                let _ = connector.set_mode(mode.as_str());
                self.reattach(entry).await;
            }
        }
        again
    }

    /// Connects the session at both its ends.
    async fn bring_up(
        self: &Arc<Self>,
        entry: &Arc<Entry>,
        definition: &SessionDefinition,
        cancel: &CancellationToken,
    ) -> Result<Runtime, Failure> {
        let connector = self.connect(entry, definition, cancel).await?;
        match self.link(entry, &connector).await {
            Ok(link) => Ok(Runtime { connector, link }),
            Err(error) => {
                // A terminal the hub cannot reach is of no use to anybody.
                let _ = connector.stop().await;
                Err(Failure::ForGood(error))
            }
        }
    }

    /// Builds the connector `definition` asks for, and starts it.
    async fn connect(
        &self,
        entry: &Entry,
        definition: &SessionDefinition,
        cancel: &CancellationToken,
    ) -> Result<Arc<dyn Connector>, Failure> {
        let settings = definition::connector_settings(definition, self.rules);
        let connector = (self.build)(definition, &settings)?;
        if let Some(keeper) = &entry.keeper {
            keeper.prepare(&*connector);
        }
        let started = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Failure::Cancelled),
            started = connector.start() => started.map_err(Failure::from),
        };
        if let Err(failure) = started {
            // Whatever it had opened by then.
            let _ = connector.stop().await;
            return Err(failure);
        }
        if let Some(keeper) = &entry.keeper {
            keeper.attach(Arc::clone(&connector));
        }
        Ok(connector)
    }
}
