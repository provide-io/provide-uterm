// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What both kinds of socket do beside reading: lapsed leases are ended, a
//! silent peer is noticed, and the connection closes with a reason.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::hub::{HubError, SharedClock};
use crate::server::state::AppState;
use crate::server::{log_info, log_warn, WsReader};

/// How often lapsed leases and idle peers are looked for.
const HOUSEKEEPING_INTERVAL: Duration = Duration::from_secs(1);

/// When a peer was last heard.
pub(in crate::server) struct Activity {
    clock: SharedClock,
    last: AtomicU64,
}

impl Activity {
    pub(in crate::server) fn new(clock: SharedClock) -> Self {
        let last = AtomicU64::new(clock.monotonic().to_bits());
        Self { clock, last }
    }

    /// The peer was heard, or its message has been dealt with.
    pub(in crate::server) fn touch(&self) {
        let now = self.clock.monotonic();
        self.last.store(now.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn idle_s(&self) -> f64 {
        self.clock.monotonic() - f64::from_bits(self.last.load(Ordering::Relaxed))
    }
}

/// Why the server closes a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::server) struct Ending {
    pub(in crate::server) code: u16,
    pub(in crate::server) reason: String,
}

impl Ending {
    pub(in crate::server) fn new(code: u16, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }

    /// How a failed registration is answered.
    pub(in crate::server) fn refused(error: &HubError) -> Self {
        match error {
            HubError::Rejected(rejection) => Self::new(rejection.code, rejection.reason.as_str()),
            HubError::BrowserRoleResolution(_) => Self::new(1008, "browser role resolution failed"),
            _ => Self::new(1011, "registration failed"),
        }
    }
}

/// Ends lapsed leases of `worker_id` once a second, until the peer has been
/// silent for too long.
pub(in crate::server) async fn housekeeping(state: &AppState, worker_id: &str, peer: &Activity) {
    let limit = state.hub.config().ws_idle_timeout_s;
    loop {
        tokio::time::sleep(HOUSEKEEPING_INTERVAL).await;
        if let Err(error) = state.hub.cleanup_expired_hijack(worker_id).await {
            log_warn(&format!(
                "hijack_cleanup_failed worker_id={worker_id} error={error}"
            ));
        }
        if peer.idle_s() >= limit {
            log_info(&format!("ws_idle_timeout worker_id={worker_id}"));
            return;
        }
    }
}

/// Runs `cleanup` while the connection closes. The two do not wait for each
/// other: a peer that never answers must not stay registered meanwhile.
pub(in crate::server) async fn finish(
    reader: WsReader,
    ending: Option<Ending>,
    cleanup: impl Future<Output = ()>,
) {
    let close = async {
        if let Some(Ending { code, reason }) = ending {
            reader.close(code, &reason).await;
        }
    };
    tokio::join!(cleanup, close);
}
