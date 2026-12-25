// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The event streams and long polls that are open: how many each caller has,
//! and which end when a share viewer's access is taken away.
//!
//! The table is one for the process, keyed by server, because the two groups
//! that open streams and the one that revokes viewers share no other place.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use axum::http::StatusCode;
use tokio::sync::watch;

use crate::server::{ApiError, AppState, ServerState};
use crate::serverauth::{is_share_viewer, Principal};

/// Tells servers apart. An entry holds its server's state, so the address
/// cannot be reused while there is one.
type ServerKey = usize;

struct Viewer {
    principal: Arc<Principal>,
    ended: watch::Sender<bool>,
}

#[derive(Default)]
struct Open {
    /// Open streams and long polls by server and subject.
    counts: HashMap<(ServerKey, String), usize>,
    /// The streams of share viewers by server and session.
    viewers: HashMap<(ServerKey, String), HashMap<u64, Viewer>>,
    next: u64,
}

static OPEN: LazyLock<Mutex<Open>> = LazyLock::new(Mutex::default);

fn open() -> MutexGuard<'static, Open> {
    // Every critical section leaves the maps consistent at each step.
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key(state: &ServerState) -> ServerKey {
    Arc::as_ptr(&state.authz) as ServerKey
}

/// One open stream or long poll; dropping it makes room for another.
#[must_use]
pub(in crate::server) struct Slot {
    state: AppState,
    subject: String,
}

/// Counts a stream or long poll against its caller, who may have as many as
/// connections.
pub(in crate::server) fn admit(state: &AppState, principal: &Principal) -> Result<Slot, ApiError> {
    let max = state.config.max_connections_per_principal;
    let max = usize::try_from(max).unwrap_or(1).max(1);
    let subject = principal.subject_id.clone();
    let mut open = open();
    let count = open
        .counts
        .entry((key(state), subject.clone()))
        .or_insert(0);
    if *count >= max {
        return Err(ApiError::detail(
            StatusCode::TOO_MANY_REQUESTS,
            "too many open event streams",
        ));
    }
    *count += 1;
    drop(open);
    let state = state.clone();
    Ok(Slot { state, subject })
}

impl Drop for Slot {
    fn drop(&mut self) {
        let entry = (key(&self.state), std::mem::take(&mut self.subject));
        let mut open = open();
        if let Some(count) = open.counts.get_mut(&entry) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.counts.remove(&entry);
            }
        }
    }
}

/// A share viewer's stream, known to [`ServerState::end_revoked_streams`]
/// until it is dropped.
pub(super) struct Watched {
    state: AppState,
    session_id: String,
    id: u64,
    ended: watch::Receiver<bool>,
}

impl Watched {
    /// Registers a stream if its caller is a share viewer. Check
    /// [`Watched::revoked`] afterwards: a revocation just before found nothing
    /// to end.
    pub(super) fn register(
        state: &AppState,
        principal: &Arc<Principal>,
        session_id: &str,
    ) -> Option<Self> {
        if !is_share_viewer(principal, session_id) {
            return None;
        }
        let (sender, ended) = watch::channel(false);
        let mut open = open();
        open.next += 1;
        let id = open.next;
        let viewer = Viewer {
            principal: Arc::clone(principal),
            ended: sender,
        };
        let entry = (key(state), session_id.to_owned());
        open.viewers.entry(entry).or_default().insert(id, viewer);
        drop(open);
        Some(Self {
            state: state.clone(),
            session_id: session_id.to_owned(),
            id,
            ended,
        })
    }

    /// Waits for the access to be taken away.
    pub(super) async fn revoked(&mut self) {
        // The sender lives in the table for as long as this does.
        let _ = self.ended.wait_for(|ended| *ended).await;
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        let entry = (key(&self.state), std::mem::take(&mut self.session_id));
        let mut open = open();
        if let Some(streams) = open.viewers.get_mut(&entry) {
            streams.remove(&self.id);
            if streams.is_empty() {
                open.viewers.remove(&entry);
            }
        }
    }
}

impl ServerState {
    /// Ends the event streams of a session's share viewers whose access has
    /// been revoked, and says how many. Whoever revokes viewers calls it once
    /// the cutoff is recorded and adds the number to the sockets closed.
    #[allow(clippy::must_use_candidate)] // called for its effect as well
    pub fn end_revoked_streams(&self, session_id: &str) -> usize {
        let open = open();
        let entry = (key(self), session_id.to_owned());
        let Some(streams) = open.viewers.get(&entry) else {
            return 0;
        };
        let revoked = |viewer: &&Viewer| {
            let refused = self
                .authz
                .share_viewer_revoked(&viewer.principal, session_id);
            // Told once, counted once.
            refused && !viewer.ended.send_replace(true)
        };
        streams.values().filter(revoked).count()
    }

    /// How many event streams and long polls a subject has open.
    #[must_use]
    pub fn open_streams(&self, subject: &str) -> usize {
        let count = open().counts.get(&(key(self), subject.to_owned())).copied();
        count.unwrap_or(0)
    }
}
