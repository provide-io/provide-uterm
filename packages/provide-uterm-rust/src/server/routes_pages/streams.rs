// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How many event streams and long polls each caller has open.
//!
//! The table is one for the process, keyed by server, because the two groups
//! that open them share no other place.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use axum::http::StatusCode;

use crate::server::{ApiError, AppState, ServerState};
use crate::serverauth::Principal;

/// Tells servers apart. An entry holds its server's state, so the address
/// cannot be reused while there is one.
type ServerKey = usize;

/// Open streams and long polls by server and subject.
type Open = HashMap<(ServerKey, String), usize>;

static OPEN: LazyLock<Mutex<Open>> = LazyLock::new(Mutex::default);

fn open() -> MutexGuard<'static, Open> {
    // Every critical section leaves the map consistent at each step.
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
    let count = open.entry((key(state), subject.clone())).or_insert(0);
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
        if let Some(count) = open.get_mut(&entry) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.remove(&entry);
            }
        }
    }
}

impl ServerState {
    /// How many event streams and long polls a subject has open.
    #[must_use]
    pub fn open_streams(&self, subject: &str) -> usize {
        let count = open().get(&(key(self), subject.to_owned())).copied();
        count.unwrap_or(0)
    }
}
