// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What becomes of a session that is up, and stopping and removing it.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use super::entry::{bridge_mode, presentable, Entry, HubAway, Link, Runtime};
use super::starting::RETRY_DELAYS;
use super::worker::{LinkChange, SessionObserver, SessionWorker};
use super::{blocking, info, lock, warn, Inner, Reservation};
use crate::bridge::{BridgeConfig, InputMode, LinkError, TermBridge, TermEncoding};
use crate::connectors::Connector;
use crate::recording;
use crate::server::{RegistryError, RegistryResult, SessionLifecycle, SessionStatus};

/// How long a removal waits for the session to stop before it puts the
/// recording away and frees the id regardless.
const REMOVAL_STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the last words of a session's program may take to the hub.
const LAST_WORDS_TIMEOUT: Duration = Duration::from_secs(5);

/// `last_error` of a session that nobody stopped.
const UPSTREAM_ENDED: &str = "the session's program or peer ended";

/// How long an ephemeral session outlives its last browser, in seconds: a
/// page being reloaded comes back.
pub(super) const EMPTY_GRACE_S: f64 = 5.0;

impl Inner {
    /// Stops the session once what `connector` leads to has ended. It is not
    /// started again: that would run its command once more, which nobody has
    /// asked for.
    pub(super) fn watch_upstream(
        self: &Arc<Self>,
        entry: &Arc<Entry>,
        connector: &Arc<dyn Connector>,
    ) {
        let Some(session) = connector.session() else {
            return;
        };
        let ended = session.ended();
        let (inner, entry) = (Arc::downgrade(self), Arc::downgrade(entry));
        let watched = Arc::downgrade(connector);
        tokio::spawn(async move {
            ended.await;
            let (Some(inner), Some(entry)) = (inner.upgrade(), entry.upgrade()) else {
                return;
            };
            let same = |runtime: &Runtime| {
                std::ptr::addr_eq(Arc::as_ptr(&runtime.connector), watched.as_ptr())
            };
            inner.give_up(&entry, same, UPSTREAM_ENDED).await;
        });
    }

    /// Stops a session for `reason`, which nobody asked for, if what runs for
    /// it is still what `same` accepts.
    async fn give_up(&self, entry: &Entry, same: impl Fn(&Runtime) -> bool, reason: &str) {
        let _turn = entry.turn.lock().await;
        let Some(runtime) = entry.with(|state| state.runtime.take_if(|runtime| same(runtime)))
        else {
            return;
        };
        info(&format!(
            "hosted_session_ended session_id={} reason={reason}",
            entry.id
        ));
        if let Some(link) = &runtime.link {
            // Its viewers see what it said last.
            link.bridge.finish(LAST_WORDS_TIMEOUT).await;
        }
        take_down(entry, runtime).await;
        entry.with(|state| {
            if !state.has_agent {
                state.lifecycle = SessionLifecycle::Stopped;
                state.stopped_at = Some(self.parts.clock.wall());
                state.last_error = Some(reason.to_owned());
            }
            state.config_pending_restart = false;
        });
    }

    /// Attaches a started connector to the hub, if there is a server to do so
    /// through.
    pub(super) async fn link(
        self: &Arc<Self>,
        entry: &Arc<Entry>,
        connector: &Arc<dyn Connector>,
    ) -> Result<Option<Link>, String> {
        let Some(link) = self.link.get() else {
            return Ok(None);
        };
        let mode = bridge_mode(entry.definition().input_mode);
        let worker = Arc::new(SessionWorker::new(Arc::clone(connector)));
        let watched = Watched {
            inner: Arc::downgrade(self),
            entry: Arc::downgrade(entry),
            worker: Arc::downgrade(&worker),
            mode,
        };
        let observer = SessionObserver {
            recorder: entry.recorder.clone(),
            keeper: entry.keeper.clone(),
            link_changed: Box::new(move |change| watched.link_changed(change)),
        };
        let mut config = BridgeConfig::new(
            Arc::<SessionWorker>::clone(&worker),
            entry.id.as_str(),
            link.manager_url.as_str(),
        );
        config.input_mode = mode;
        // Byte for byte: the emulator does the decoding.
        config.encoding = TermEncoding::Latin1;
        config.bearer_token.clone_from(&link.worker_token);
        config.record_screens = observer.wants_screens();
        config.observer = Some(Arc::new(observer));
        let bridge = TermBridge::with_backoff(config, RETRY_DELAYS.to_vec())
            .map_err(|error| error.to_string())?;
        bridge.start().await.map_err(|error| error.to_string())?;
        Ok(Some(Link {
            bridge,
            worker,
            mode,
        }))
    }

    /// Gives a session that is up a new bridge if its own has given up, or
    /// would announce a mode the session no longer has. Call it in the
    /// session's turn.
    pub(super) async fn reattach(self: &Arc<Self>, entry: &Arc<Entry>) {
        let mode = bridge_mode(entry.definition().input_mode);
        let Some((connector, old)) = entry.with(|state| {
            let runtime = state.runtime.as_mut()?;
            Some((Arc::clone(&runtime.connector), runtime.link.take()))
        }) else {
            return;
        };
        let put = |link| {
            entry.with(|state| {
                if let Some(runtime) = &mut state.runtime {
                    runtime.link = link;
                }
            });
        };
        if let Some(old) = old {
            if old.mode == mode && old.bridge.is_running().await {
                put(Some(old));
                return;
            }
            old.bridge.stop().await;
        }
        match self.link(entry, &connector).await {
            Ok(link) => put(link),
            Err(error) => warn(&format!(
                "session_link_failed session_id={} error={error}",
                entry.id
            )),
        }
    }

    /// Stops a session. A start in progress is given up, and so are those
    /// that wait behind it.
    pub(super) async fn stop(&self, entry: &Entry) -> RegistryResult<SessionStatus> {
        let cancel = entry.with(|state| {
            state.stops = state.stops.wrapping_add(1);
            state.starting.clone()
        });
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        let _turn = entry.turn.lock().await;
        let runtime = entry.with(|state| {
            state.starting = None;
            state.runtime.take()
        });
        if let Some(runtime) = runtime {
            take_down(entry, runtime).await;
        }
        entry.with(|state| {
            state.has_agent = false;
            state.lifecycle = SessionLifecycle::Stopped;
            state.stopped_at = Some(self.parts.clock.wall());
            state.config_pending_restart = false;
        });
        Ok(self.status(entry))
    }

    /// Stops a session that is not coming back, waiting only so long. `false`
    /// when it did not stop in time: it goes on stopping, but records nothing
    /// more.
    pub(super) async fn stop_within_limit(self: &Arc<Self>, entry: &Arc<Entry>) -> bool {
        let (inner, stopped) = (Arc::clone(self), Arc::clone(entry));
        let stop = tokio::spawn(async move {
            let _ = inner.stop(&stopped).await;
        });
        if tokio::time::timeout(REMOVAL_STOP_TIMEOUT, stop)
            .await
            .is_ok()
        {
            return true;
        }
        warn(&format!(
            "session_removal_stop_timed_out session_id={} timeout_s={}",
            entry.id,
            REMOVAL_STOP_TIMEOUT.as_secs()
        ));
        if let Some(recorder) = &entry.recorder {
            recorder.retire();
        }
        false
    }

    /// Removes a session, and with `only` just that very one. One that does
    /// not exist, or that somebody else is removing, is fine.
    pub(super) async fn delete(
        self: &Arc<Self>,
        session_id: &str,
        only: Option<&Arc<Entry>>,
    ) -> RegistryResult<()> {
        let (entry, reservation) = {
            let mut sessions = lock(&self.sessions);
            let Some(entry) = sessions.entries.get(session_id) else {
                return Ok(());
            };
            if only.is_some_and(|only| !Arc::ptr_eq(only, entry)) {
                return Ok(());
            }
            let Some(entry) = sessions.entries.shift_remove(session_id) else {
                return Ok(());
            };
            let (holder, _) = tokio::sync::watch::channel(());
            sessions.reserved.insert(session_id.to_owned(), holder);
            let reservation = Reservation {
                inner: Arc::clone(self),
                id: session_id.to_owned(),
            };
            (entry, reservation)
        };
        entry.with(|state| state.removed = true);
        let inner = Arc::clone(self);
        super::shielded(async move { inner.finish_removal(&entry, reservation).await }).await
    }

    async fn finish_removal(
        self: Arc<Self>,
        entry: &Arc<Entry>,
        reservation: Reservation,
    ) -> RegistryResult<()> {
        if let Some(tunnels) = &self.parts.tunnels {
            // Whoever has the id next shares nothing yet.
            tunnels.delete_token(&entry.id);
            tunnels.discard_invites_for_session(&entry.id);
        }
        self.tell_changed(&entry.id);
        self.parts.hub.registry().end_session(&entry.id);
        // Stopped first: what it writes last belongs to the recording that is
        // put away, not to a successor's.
        self.stop_within_limit(entry).await;
        if let Some(webhooks) = &self.parts.webhooks {
            webhooks.forget_session(&entry.id).await;
        }
        let (store, capture) = (
            Arc::clone(&self.parts.recording),
            self.parts.capture_state.clone(),
        );
        let id = entry.id.clone();
        let retired = blocking(move || {
            if let Some(capture) = capture {
                capture.end(&id);
            }
            recording::retire(&*store, &id)
        })
        .await;
        drop(reservation);
        retired?.map_err(|error| RegistryError::Internal(error.to_string()))
    }

    /// The last browser has left `session_id`. An ephemeral session goes too,
    /// unless one comes back soon.
    pub(super) fn browsers_left(self: &Arc<Self>, session_id: &str) {
        let Ok(entry) = self.find(session_id) else {
            return;
        };
        if !entry.definition().ephemeral {
            return;
        }
        let turn = entry.emptied.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        let inner = Arc::downgrade(self);
        let clock = Arc::clone(&self.parts.clock);
        tokio::spawn(async move {
            clock.sleep(EMPTY_GRACE_S).await;
            let Some(inner) = inner.upgrade() else {
                return;
            };
            // Left again since: that time counts.
            let current = entry.emptied.load(Ordering::SeqCst) == turn;
            if !current || inner.parts.hub.browser_count(&entry.id) > 0 {
                return;
            }
            info(&format!(
                "ephemeral_session_removed session_id={}",
                entry.id
            ));
            if let Err(error) = inner.delete(&entry.id, Some(&entry)).await {
                warn(&format!(
                    "ephemeral_session_not_removed session_id={} error={error}",
                    entry.id
                ));
            }
        });
    }
}

/// The session whose bridge is watched.
struct Watched {
    inner: Weak<Inner>,
    entry: Weak<Entry>,
    /// Of that very bridge.
    worker: Weak<SessionWorker>,
    /// The mode every one of its connections opens with.
    mode: InputMode,
}

impl Watched {
    /// A connection to the hub is tried, was made, or has ended.
    fn link_changed(&self, change: LinkChange<'_>) {
        let (Some(inner), Some(entry)) = (self.inner.upgrade(), self.entry.upgrade()) else {
            return;
        };
        let error = match change {
            LinkChange::Tried => {
                entry.with(|state| {
                    if let Some(away) = &mut state.hub_away {
                        away.tried = true;
                    }
                });
                return;
            }
            LinkChange::Up => {
                if let Some(worker) = self.worker.upgrade() {
                    worker.begin(self.mode.as_str());
                }
                None
            }
            LinkChange::Ended(error) => error,
        };
        let away = error.map(|error| HubAway {
            error: presentable(&error.to_string()),
            tried: false,
        });
        entry.with(|state| state.hub_away.clone_from(&away));
        if let Some(reason) = away.filter(|_| error.is_some_and(LinkError::is_permanent)) {
            // The bridge does not come back: another worker is in its place,
            // or the hub will not have it.
            let worker = Weak::clone(&self.worker);
            tokio::spawn(async move {
                let same = |runtime: &Runtime| {
                    let link = runtime.link.as_ref();
                    link.is_some_and(|link| Weak::ptr_eq(&Arc::downgrade(&link.worker), &worker))
                };
                inner.give_up(&entry, same, &reason.error).await;
            });
        } else if matches!(change, LinkChange::Ended(_))
            && bridge_mode(entry.definition().input_mode) != self.mode
        {
            // The bridge is about to open another with a mode that is no
            // longer the session's.
            tokio::spawn(async move {
                let _turn = entry.turn.lock().await;
                inner.reattach(&entry).await;
            });
        }
    }
}

/// Takes down what runs for a session. The hub hears of it first: a worker
/// that outlived its terminal would still look as if it could be hijacked.
pub(super) async fn take_down(entry: &Entry, runtime: Runtime) {
    if let Some(link) = runtime.link {
        link.bridge.stop().await;
    }
    if let Some(recorder) = &entry.recorder {
        recorder.settle().await;
    }
    if let Some(keeper) = &entry.keeper {
        keeper.save_last().await;
    }
    if let Err(error) = runtime.connector.stop().await {
        warn(&format!(
            "session_connector_stop_failed session_id={} error={}",
            entry.id,
            presentable(&error.to_string())
        ));
    }
}
