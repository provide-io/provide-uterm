// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Telling those who can decide about a held command that it waits (Python
//! `approval_announcements.py`).
//!
//! They read all of it. Whoever else is shown a held command reads it without
//! its secrets: it was typed at somebody else's keyboard, and no terminal
//! showed it.
//!
//! A held fan-out belongs to a group, which has neither browsers nor events of
//! its own. It is announced in the sessions it would type in: in their events,
//! and to those connected to them who can decide about it.

use futures_util::future::join_all;
use serde_json::json;

use super::approvals::{ApprovalRequest, ApprovalStatus};
use super::encode::{encode_browser_frame, object};
use super::ext::Role;
use super::router_broadcast::send_to_browser;
use super::socket::BrowserConn;
use super::termhub::TermHub;
use crate::redaction::redact_credentials;

/// The frame that announces `request`, with `command` for what it holds.
fn pending(request: &ApprovalRequest, command: &str) -> String {
    encode_browser_frame(&object(json!({
        "type": "approval_pending",
        "command": command,
        "request_id": request.id,
        "expires_at": request.expires_at,
    })))
}

impl TermHub {
    /// Whether the approval routes would let whoever is behind `ws` decide. An
    /// admin of the one session, by a share link say, is not one of them.
    async fn can_decide(&self, ws: &BrowserConn, role: Role, held: &ApprovalRequest) -> bool {
        match &self.config().resolve_browser_role {
            Some(resolver) if role == Role::Admin => resolver.can_decide(ws, held).await,
            _ => false,
        }
    }

    fn still_waits(&self, request: &ApprovalRequest) -> bool {
        let known = self.approvals().get(&request.id);
        known.is_some_and(|known| {
            known.revision == request.revision && known.status == ApprovalStatus::Pending
        })
    }

    /// Sends the browsers of `worker_id` one of two frames, by whether they can
    /// decide about `request`. One that still starts up is shown later what waits
    /// then. Whoever only watches is told nothing.
    async fn tell_browsers(
        &self,
        worker_id: &str,
        request: &ApprovalRequest,
        deciders: &str,
        others: Option<&str>,
        is_current: impl Fn() -> bool + Send + Sync,
    ) {
        let is_current = &is_current;
        let mut browsers = self.live_browsers(worker_id);
        browsers.retain(|(ws, _)| !ws.socket().only_watches());
        let sends = browsers.into_iter().map(|(ws, role)| {
            async move {
                let decides = self.can_decide(&ws, role, request).await;
                let payload = if decides { Some(deciders) } else { others };
                // Asking who decides may take its time.
                let payload = payload.filter(|_| is_current())?;
                send_to_browser(&ws, payload).await.is_err().then_some(ws)
            }
        });
        let dead = join_all(sends).await.into_iter().flatten().collect();
        // The announcement stands whoever is gone.
        let _ = self.forget_dead(worker_id, dead).await;
    }

    /// Tells everybody in the session of `request` that it waits.
    pub(super) async fn announce_hold(&self, request: &ApprovalRequest) {
        let whole = pending(request, &request.command);
        let shown = pending(request, &redact_credentials(&request.command));
        let is_current = || self.still_waits(request);
        let worker_id = &request.worker_id;
        self.tell_browsers(worker_id, request, &whole, Some(&shown), is_current)
            .await;
    }

    /// Tells those who can decide, in each session of `request`, that it waits.
    pub async fn announce_fanout_hold(&self, request: &ApprovalRequest) {
        let whole = pending(request, &request.command);
        for worker_id in &request.worker_ids {
            let is_current = || self.still_waits(request);
            self.tell_browsers(worker_id, request, &whole, None, is_current)
                .await;
        }
    }

    /// Tells the sessions `request` concerns what became of it.
    pub async fn announce_outcome(
        &self,
        request: &ApprovalRequest,
        status: ApprovalStatus,
        detail: Option<&str>,
    ) {
        let outcome =
            object(json!({"request_id": request.id, "outcome": status.as_str(), "detail": detail}));
        let mut msg = outcome.clone();
        msg.insert("type".to_owned(), "approval_resolved".into());
        if !request.is_fanout {
            // Not terminal content, so no policy is asked and nothing can fail.
            let _ = self.broadcast(&request.worker_id, &msg).await;
            self.append_event(&request.worker_id, "approval_resolved", outcome);
            return;
        }
        let frame = encode_browser_frame(&msg);
        for worker_id in &request.worker_ids {
            self.tell_browsers(worker_id, request, &frame, None, || true)
                .await;
            self.append_event(worker_id, "approval_resolved", outcome.clone());
        }
    }

    /// Shows `ws`, which just connected to `worker_id`, what waits there if it
    /// can decide.
    pub async fn show_pending_approvals(&self, worker_id: &str, ws: &BrowserConn, role: Role) {
        let mut waiting = self.approvals().pending_approvals();
        waiting.retain(|request| {
            request.worker_id == worker_id || request.worker_ids.iter().any(|id| id == worker_id)
        });
        for request in waiting {
            if !self.can_decide(ws, role, &request).await {
                continue;
            }
            // It may have been decided meanwhile, and the admin was told so then.
            if self.still_waits(&request) {
                // The route of a dead browser notices on its own.
                let _ = send_to_browser(ws, &pending(&request, &request.command)).await;
            }
        }
    }
}
