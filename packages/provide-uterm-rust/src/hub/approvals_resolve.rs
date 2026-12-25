// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Acting on an approval decision (Go `hub/approvals_resolve.go`, Python
//! `core_orchestration.resolve_approval`).

use serde_json::json;

use super::approvals::{ApprovalRequest, ApprovalStatus};
use super::browser_input::{InputOutcome, Route};
use super::encode::object;
use super::errors::OwnedInputDenied;
use super::input_reservation::{InputClaim, ReservedWorker};
use super::reservation::OPERATION_TIMEOUT;
use super::socket::BrowserConn;
use super::termhub::TermHub;

/// How a decision turned out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalResolution {
    /// `Approved`, `Rejected`, or `Refused` when an approved command could not
    /// be delivered.
    pub status: ApprovalStatus,
    /// Why it was refused, or what became of input typed while waiting.
    pub detail: Option<&'static str>,
}

/// Settles a claimed request should its resolution die halfway.
struct Settlement<'a> {
    hub: &'a TermHub,
    request: &'a ApprovalRequest,
}

impl Settlement<'_> {
    /// Records the final status and releases the browser.
    fn settle(&self, status: ApprovalStatus) {
        // Rejected requests were final when claimed.
        let _ = self
            .hub
            .approvals()
            .finalize(&self.request.id, self.request.revision, status);
        self.hub.release_origin(self.request);
    }
}

impl Drop for Settlement<'_> {
    fn drop(&mut self) {
        self.settle(ApprovalStatus::Refused);
    }
}

fn rejection_banner(command: &str, reason: Option<&str>) -> String {
    let reason = reason
        .filter(|r| !r.is_empty())
        .map_or_else(String::new, |r| format!(" \x1b[33mReason: {r}\x1b[0m"));
    format!(
        "\r\x1b[31m[REJECTED] Command '{}' blocked by Admin.\x1b[0m{reason}\r",
        command.trim()
    )
}

impl TermHub {
    fn release_origin(&self, request: &ApprovalRequest) {
        if let Some(ws) = &request.origin_browser {
            self.release_parked(ws, request.revision);
        } else {
            self.release_rest_parked(&request.worker_id, request.revision);
        }
    }

    /// Carries out a decision about a pending request, once: later or
    /// concurrent decisions, and one that comes too late, get `None`.
    ///
    /// An approved command is delivered if its sender may still type, followed
    /// by what the browser typed meanwhile, which is judged like any input. A
    /// rejected one is announced to the browsers. The caller checks that
    /// `resolver` is an admin and not the submitter. Fan-out requests belong to
    /// the fan-out controller and get `None`.
    pub async fn resolve_approval(
        &self,
        request_id: &str,
        approve: bool,
        reason: Option<&str>,
        resolver: Option<&str>,
    ) -> Option<ApprovalResolution> {
        let (hub, id) = (self.clone(), request_id.to_owned());
        let reason = reason.map(str::to_owned);
        let resolver = resolver.unwrap_or("unknown").to_owned();
        self.shielded(async move { hub.decide(&id, approve, reason.as_deref(), &resolver).await })
            .await
            .unwrap_or(None)
    }

    async fn decide(
        &self,
        request_id: &str,
        approve: bool,
        reason: Option<&str>,
        resolver: &str,
    ) -> Option<ApprovalResolution> {
        let found = self.approvals().get(request_id).filter(|r| !r.is_fanout)?;
        let claimed_as = if approve {
            ApprovalStatus::Resolving
        } else {
            ApprovalStatus::Rejected
        };
        let claimed = self
            .approvals()
            .claim(request_id, found.revision, claimed_as);
        let Some(request) = claimed else {
            self.settle_expired(self.approvals().notify_expired()).await;
            return None;
        };
        let settlement = Settlement {
            hub: self,
            request: &request,
        };
        let resolution = if approve {
            let (delivered, detail) = self.deliver_approved(&request).await;
            let status = if delivered {
                ApprovalStatus::Approved
            } else {
                ApprovalStatus::Refused
            };
            ApprovalResolution { status, detail }
        } else {
            let banner = rejection_banner(&request.command, reason);
            let msg = object(json!({"type": "term", "data": banner}));
            if let Err(error) = self.broadcast(&request.worker_id, &msg).await {
                Self::log().warn(&format!("approval_banner_failed error={error}"));
            }
            ApprovalResolution {
                status: ApprovalStatus::Rejected,
                detail: None,
            }
        };
        settlement.settle(resolution.status);
        self.announce_outcome(&request, resolution.status, resolution.detail)
            .await;
        Self::log().info(&format!(
            "approval_resolved request_id={request_id} outcome={} resolver={resolver}",
            resolution.status.as_str()
        ));
        Some(resolution)
    }

    /// Delivers the command and what was typed after it, over one reservation
    /// so that nobody else's input comes between.
    async fn deliver_approved(&self, request: &ApprovalRequest) -> (bool, Option<&'static str>) {
        let worker_id = request.worker_id.as_str();
        let Some(generation) = request.origin_generation else {
            return (false, Some("invalid_owner"));
        };
        let claim = if let Some(ws) = &request.origin_browser {
            InputClaim::Browser {
                ws: ws.clone(),
                generation: Some(generation),
            }
        } else if let Some(hijack_id) = self.rest_lease_parked_for(worker_id, request.revision) {
            InputClaim::Rest {
                hijack_id,
                generation: Some(generation),
            }
        } else {
            return (false, Some("invalid_owner"));
        };
        let reserved = match self.reserve_input(worker_id, &claim).await {
            Ok(reserved) => reserved,
            Err(OwnedInputDenied::NoWorker) => return (false, Some("no_worker")),
            Err(OwnedInputDenied::Cancelled) => return (false, Some("cancelled")),
            Err(_) => return (false, Some("invalid_owner")),
        };
        let msg = object(json!({
            "type": "input", "data": request.command, "ts": self.wall(),
        }));
        if self
            .send_reserved(worker_id, &reserved, &msg)
            .await
            .is_err()
        {
            return (false, Some("no_worker"));
        }
        // Nothing is kept for a REST client.
        let detail = match &request.origin_browser {
            Some(ws) => self.replay_held(request, ws, generation, &reserved).await,
            None => None,
        };
        for notice in reserved.finish() {
            self.announce_pending(worker_id, &notice).await;
        }
        (true, detail)
    }

    /// Passes on what `ws` typed while it waited, until nothing is left or it
    /// has to wait again.
    async fn replay_held(
        &self,
        request: &ApprovalRequest,
        ws: &BrowserConn,
        generation: u64,
        reserved: &ReservedWorker,
    ) -> Option<&'static str> {
        let worker_id = request.worker_id.as_str();
        let mut detail = None;
        let deadline = tokio::time::Instant::now() + OPERATION_TIMEOUT;
        let route = Route::Reserved(generation, reserved);
        while let Some(held) = self.take_held_input(ws, request.revision) {
            // Others wait for the worker, so a browser that keeps typing into a
            // slow gate must not hold it for good.
            if tokio::time::Instant::now() >= deadline {
                return Some("replay_failed");
            }
            match self.process_input(worker_id, ws, &held, route).await {
                Ok(InputOutcome::Held) => return Some("replay_pending"),
                Ok(InputOutcome::SendFailed) => return Some("replay_failed"),
                Ok(InputOutcome::Blocked | InputOutcome::Collision) | Err(_) => {
                    detail = Some("replay_blocked");
                }
                Ok(_) => {}
            }
        }
        detail
    }

    async fn announce_outcome(
        &self,
        request: &ApprovalRequest,
        status: ApprovalStatus,
        detail: Option<&str>,
    ) {
        let outcome = status.as_str();
        let msg = object(json!({
            "type": "approval_resolved",
            "outcome": outcome,
            "request_id": request.id,
            "detail": detail,
        }));
        // Not terminal content, so no policy is asked and nothing can fail.
        let _ = self.broadcast(&request.worker_id, &msg).await;
        self.append_event(
            &request.worker_id,
            "approval_resolved",
            object(json!({"request_id": request.id, "outcome": outcome, "detail": detail})),
        );
    }

    /// Expires overdue approval requests, releases their browsers and tells
    /// everybody. Call it regularly.
    pub async fn cleanup_expired_approvals(&self) {
        self.settle_expired(self.approvals().cleanup_expired())
            .await;
    }

    async fn settle_expired(&self, expired: Vec<ApprovalRequest>) {
        // All before the first await: none stays parked if this is dropped.
        for request in &expired {
            self.release_origin(request);
        }
        for request in &expired {
            self.announce_outcome(request, ApprovalStatus::Timeout, Some("expired"))
                .await;
        }
    }
}
