// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The audit trail: who changed what, from where. Reference
//! `provide.uterm.server.audit`.
//!
//! Every group of routes records through [`Audit`]. A record always goes to the
//! log and, with `audit.chain_enabled`, also to the [`AuditChain`], whose head
//! the control plane remembers.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde_json::Value;

use super::auth::Peer;
use super::routes::RouteGroup;
use super::state::AppState;
use crate::audit::{announce, log, AuditChain, AuditChainError, AuditEvent};

/// The caller's address as audit records name it.
#[derive(Debug, Clone)]
pub(super) struct SourceIp(pub(super) String);

impl<S: Send + Sync> FromRequestParts<S> for SourceIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<Peer>();
        Ok(Self(peer.map_or_else(
            || "unknown".to_owned(),
            |Peer(address)| address.ip().to_canonical().to_string(),
        )))
    }
}

/// One audit record: `action`, the subject who did it, the session it was done
/// to (empty when none was) and the details, which must hold no secret.
#[derive(Debug)]
pub(super) struct Audit<'a> {
    pub(super) action: &'static str,
    pub(super) principal: &'a str,
    pub(super) session_id: &'a str,
    pub(super) source: &'a SourceIp,
    pub(super) detail: Value,
}

impl Audit<'_> {
    /// Records it. By the time this returns the record is on disk, or it is
    /// logged that it is not: a full disk stops nobody from working.
    pub(super) async fn record(self, state: &AppState) {
        let event = AuditEvent {
            action: self.action.to_owned(),
            principal: self.principal.to_owned(),
            session_id: self.session_id.to_owned(),
            source_ip: self.source.0.clone(),
            detail: self.detail,
        };
        announce(&event, state.clock.wall());
        let Some(chain) = state.audit.clone() else {
            return;
        };
        let action = self.action;
        // It waits for the disk. Once begun it ends, also when the client who
        // caused it hangs up.
        let appended = tokio::task::spawn_blocking(move || chain.append(&event)).await;
        let failure = match appended {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        log().warn(&format!(
            "audit_chain_append_failed action={action} error={failure}"
        ));
    }
}

/// The loop that remembers the chain's head.
pub(super) fn routes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state).background(Arc::new(|state, mut stop| {
        Box::pin(async move {
            if state.audit.is_none() {
                return;
            }
            let interval = state.config.control_plane.reap_interval_s;
            let interval = Duration::from_secs(u64::try_from(interval).unwrap_or(1).max(1));
            loop {
                let stopping = tokio::time::timeout(interval, stop.wait_for(|stop| *stop));
                let stopped = stopping.await.is_ok();
                if stopped {
                    return;
                }
                checkpoint(&state).await;
            }
        })
    }))
}

/// Verifies the chain and picks up where it ends. The server does this before
/// it is ready.
pub(super) async fn resume(state: &AppState) {
    run(state, "audit_chain_resume_failed", AuditChain::resume).await;
}

/// Has the control plane remember the chain's head.
pub(super) async fn checkpoint(state: &AppState) {
    run(state, "audit_head_checkpoint_error", AuditChain::checkpoint).await;
}

async fn run(
    state: &AppState,
    failed: &str,
    step: impl FnOnce(&AuditChain) -> Result<(), AuditChainError> + Send + 'static,
) {
    let Some(chain) = state.audit.clone() else {
        return;
    };
    let failure = match tokio::task::spawn_blocking(move || step(&chain)).await {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error.to_string(),
        Err(error) => error.to_string(),
    };
    log().error(&format!("{failed} error={failure}"));
}
