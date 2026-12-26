// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Commands that need a second person's approval.

use async_trait::async_trait;
use serde_json::{json, Map};
use uuid::Uuid;

use super::controller::FanOutController;
use super::models::{FanOutGroup, FanOutResult};
use crate::hub::{
    ApprovalRequest, ApprovalStatus, Event, PolicyAction, PolicyContext, PolicyDecision,
    PolicyGateError, Role as HubRole,
};
use crate::redaction::redact_credentials;
use crate::serverauth::{Principal, Role};

/// Seconds a held command waits.
pub const APPROVAL_TIMEOUT_S: f64 = 300.0;

/// Characters of a held command that the event about it shows.
const EVENT_COMMAND_CHARS: usize = 500;

/// Judges fan-out commands.
#[async_trait]
pub trait FanOutPolicyGate: Send + Sync {
    /// Judges one command.
    ///
    /// # Errors
    ///
    /// When no decision could be made; the command is then not sent.
    async fn intercept_fanout(
        &self,
        command: &str,
        context: &PolicyContext,
        group_id: &str,
    ) -> Result<PolicyDecision, PolicyGateError>;
}

/// A command that waits, with everything needed to send it.
pub(super) struct Held {
    revision: u64,
    group_id: String,
    command: String,
    timings: (Option<i64>, Option<i64>),
    principal: Principal,
}

/// How a decision about a held command turned out.
#[derive(Debug, Clone, PartialEq)]
pub struct FanOutResolution {
    /// `Approved`, `Rejected`, or `Refused` when an approved command reached
    /// nobody.
    pub status: ApprovalStatus,
    /// Why it was refused, or which members failed.
    pub detail: Option<String>,
    /// The dispatch, if there was one.
    pub result: Option<FanOutResult>,
}

/// The reference's verdict on a released command: whether it counts as
/// delivered, and what to say. Who decides is told also which members failed;
/// their sessions are not told of each other.
fn verdict(result: &FanOutResult) -> (ApprovalStatus, Option<String>) {
    let any_ok = result.results.iter().any(|member| member.ok);
    let has_failed = !result.failed_sessions.is_empty();
    match &result.error {
        Some(error) => (
            ApprovalStatus::Refused,
            Some(format!("fanout_error:{error}")),
        ),
        None if has_failed && any_ok => {
            let detail = "fanout_partial_failure".to_owned();
            (ApprovalStatus::Approved, Some(detail))
        }
        None if has_failed => {
            let detail = "fanout_delivery_failed".to_owned();
            (ApprovalStatus::Refused, Some(detail))
        }
        None if !any_ok => {
            let detail = "fanout_no_targets".to_owned();
            (ApprovalStatus::Refused, Some(detail))
        }
        None => (ApprovalStatus::Approved, None),
    }
}

/// The detail with the members that failed.
fn naming_members(detail: &str, result: Option<&FanOutResult>) -> String {
    match result.filter(|result| result.error.is_none() && !result.failed_sessions.is_empty()) {
        Some(result) => format!("{detail}:{}", result.failed_sessions.join(",")),
        None => detail.to_owned(),
    }
}

/// Settles a claimed request should its release die halfway.
struct Settlement<'a> {
    controller: &'a FanOutController,
    request: &'a ApprovalRequest,
    status: ApprovalStatus,
}

impl Drop for Settlement<'_> {
    fn drop(&mut self) {
        // Approved and Refused are the statuses a request can end in.
        let _ = self.controller.hub.approvals().finalize(
            &self.request.id,
            self.request.revision,
            self.status,
        );
    }
}

impl FanOutController {
    pub(super) fn forget_expired_holds(&self) {
        let held = std::sync::Arc::downgrade(&self.held);
        self.hub.approvals().subscribe_expired(move |request| {
            let Some(held) = held.upgrade() else {
                return;
            };
            let mut held = held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held
                .get(&request.id)
                .is_some_and(|h| h.revision == request.revision)
            {
                held.remove(&request.id);
            }
        });
    }

    fn take_held(&self, request: &ApprovalRequest) -> Option<Held> {
        let mut held = self.held();
        held.get(&request.id)
            .filter(|h| h.revision == request.revision)?;
        held.remove(&request.id)
    }

    /// Asks the policy gate about a command to the members of `group` the
    /// caller may read. `None` means go ahead; anything else is the answer to
    /// the caller.
    pub(super) async fn consult_gate(
        &self,
        group: &FanOutGroup,
        command: &str,
        principal: &Principal,
        timings: (Option<i64>, Option<i64>),
    ) -> Option<FanOutResult> {
        let decision = self.judge(group, command, principal).await?;
        if decision.action == PolicyAction::Hold {
            return Some(self.hold(group, command, principal, timings).await);
        }
        self.refusal(&group.group_id, command, decision)
    }

    /// What the gate says; `None` without one. A gate that fails says no. A
    /// group is of its maker, and what it types in is of the tenant of each
    /// member.
    async fn judge(
        &self,
        group: &FanOutGroup,
        command: &str,
        principal: &Principal,
    ) -> Option<PolicyDecision> {
        let gate = self.config.policy_gate.as_ref()?;
        let role = match principal.roles.last() {
            Some(Role::Admin) => HubRole::Admin,
            Some(Role::Operator) => HubRole::Operator,
            Some(Role::Viewer) | None => HubRole::Viewer,
        };
        let group_id = group.group_id.as_str();
        let mut tenants = Map::new();
        for worker_id in &group.worker_ids {
            let tenant = self.hub.session_tenant(worker_id).await;
            tenants.insert(worker_id.clone(), json!(tenant));
        }
        let context = PolicyContext {
            worker_id: format!("group:{group_id}"),
            client_id: principal.subject_id.clone(),
            tenant_id: principal.tenant_id.clone(),
            session_tenant_id: None,
            role: Some(role),
            action: Some("fanout_send".to_owned()),
            metadata: [
                ("is_fanout".to_owned(), json!(true)),
                ("group_id".to_owned(), json!(group_id)),
                ("session_tenant_ids".to_owned(), tenants.into()),
            ]
            .into_iter()
            .collect(),
        };
        let judged = gate.intercept_fanout(command, &context, group_id).await;
        Some(judged.unwrap_or_else(|error| {
            Self::log().error(&format!("fanout_policy_failed error={error}"));
            let mut decision = PolicyDecision::new(PolicyAction::Deny);
            decision.reason = Some("fan-out policy check failed".to_owned());
            decision
        }))
    }

    /// The answer to the caller when the gate says no.
    fn refusal(
        &self,
        group_id: &str,
        command: &str,
        decision: PolicyDecision,
    ) -> Option<FanOutResult> {
        if decision.action != PolicyAction::Deny {
            return None;
        }
        let reason = decision.reason.filter(|reason| !reason.is_empty());
        let reason = reason
            .as_deref()
            .unwrap_or("Command blocked by fan-out policy");
        Some(self.unsent(group_id, command, Some(reason)))
    }

    async fn hold(
        &self,
        group: &FanOutGroup,
        command: &str,
        principal: &Principal,
        timings: (Option<i64>, Option<i64>),
    ) -> FanOutResult {
        let group_id = group.group_id.as_str();
        let id = Uuid::new_v4().simple().to_string();
        let now = self.config.clock.wall();
        let mut request = ApprovalRequest {
            id: id.clone(),
            worker_id: format!("group:{group_id}"),
            submitter_id: principal.subject_id.clone(),
            submitter_tenant_id: principal.tenant_id.clone(),
            command: command.to_owned(),
            status: ApprovalStatus::Pending,
            created_at: now,
            expires_at: now + APPROVAL_TIMEOUT_S,
            group_id: Some(group_id.to_owned()),
            is_fanout: true,
            worker_ids: group.worker_ids.clone(),
            revision: 0,
            origin_browser: None,
            origin_generation: None,
        };
        {
            // Held across both steps: a decision must find the command.
            let mut held = self.held();
            request.revision = match self.hub.approvals().add(request.clone()) {
                Ok(revision) => revision,
                Err(error) => {
                    return self.unsent(group_id, command, Some(&error.to_string()));
                }
            };
            held.insert(
                id.clone(),
                Held {
                    revision: request.revision,
                    group_id: group_id.to_owned(),
                    command: command.to_owned(),
                    timings,
                    principal: principal.clone(),
                },
            );
        }
        // Redacted whole: a cut could leave part of a secret that no rule knows.
        let shown = redact_credentials(command);
        let shown: String = shown.chars().take(EVENT_COMMAND_CHARS).collect();
        let event: Event = [
            ("group_id".to_owned(), json!(group_id)),
            ("command".to_owned(), json!(shown)),
            ("request_id".to_owned(), json!(id)),
            ("principal".to_owned(), json!(principal.subject_id)),
        ]
        .into_iter()
        .collect();
        // A group has no events of its own; those of its sessions are what
        // somebody who decides reads.
        for worker_id in &group.worker_ids {
            self.hub
                .append_event(worker_id, "terminal.fanout.hold", event.clone());
        }
        self.hub.announce_hold(&request).await;
        FanOutResult {
            send_id: id.clone(),
            approval_required: true,
            approval_id: Some(id),
            ..self.unsent(group_id, command, None)
        }
    }

    /// Decides a held command, once: later or concurrent decisions, ones that
    /// come too late, and requests that are not fan-out get `None`.
    ///
    /// An approved command is authorized again, as its submitter, and sent.
    /// The caller checks that `resolver` is an admin and not the submitter.
    /// The decision is carried out even if this future is dropped.
    pub async fn resolve_approval(
        &self,
        request_id: &str,
        approve: bool,
        resolver: &str,
    ) -> Option<FanOutResolution> {
        let (controller, id) = (self.clone(), request_id.to_owned());
        let resolver = resolver.to_owned();
        let decided = tokio::spawn(async move { controller.decide(&id, approve, &resolver).await });
        decided.await.unwrap_or_else(|error| {
            Self::log().error(&format!("fanout_release_failed error={error}"));
            None
        })
    }

    async fn decide(
        &self,
        request_id: &str,
        approve: bool,
        resolver: &str,
    ) -> Option<FanOutResolution> {
        let approvals = self.hub.approvals();
        let found = approvals.get(request_id).filter(|r| r.is_fanout)?;
        let claimed_as = if approve {
            ApprovalStatus::Resolving
        } else {
            ApprovalStatus::Rejected
        };
        // An expired hold is forgotten by the hub's sweep.
        let request = approvals.claim(request_id, found.revision, claimed_as)?;
        let held = self.take_held(&request);
        if !approve {
            Self::log().info(&format!(
                "fanout_approval_rejected request_id={request_id} by={resolver}"
            ));
            let status = ApprovalStatus::Rejected;
            self.hub.announce_outcome(&request, status, None).await;
            return Some(FanOutResolution {
                status,
                detail: None,
                result: None,
            });
        }
        let mut settlement = Settlement {
            controller: self,
            request: &request,
            status: ApprovalStatus::Refused,
        };
        let result = match held {
            Some(held) => Some(self.release(held).await),
            None => None,
        };
        let not_pending = Some("fanout_approval_not_pending".to_owned());
        let (status, detail) = result
            .as_ref()
            .map_or((ApprovalStatus::Refused, not_pending), verdict);
        settlement.status = status;
        drop(settlement);
        self.hub
            .announce_outcome(&request, status, detail.as_deref())
            .await;
        Self::log().info(&format!(
            "fanout_approval_released request_id={request_id} by={resolver} status={}",
            status.as_str()
        ));
        Some(FanOutResolution {
            status,
            detail: detail.map(|detail| naming_members(&detail, result.as_ref())),
            result,
        })
    }

    /// Sends an approved command, unless the gate forbids it by now. That it
    /// would hold it once more is what the approval is for.
    async fn release(&self, held: Held) -> FanOutResult {
        let (group_id, command) = (held.group_id.as_str(), held.command.as_str());
        match self.authorize(group_id, &held.principal).await {
            Ok(snapshot) => {
                let decision = self.judge(&snapshot.group, command, &held.principal).await;
                let refused = decision.and_then(|said| self.refusal(group_id, command, said));
                if let Some(refused) = refused {
                    return refused;
                }
                self.dispatch(snapshot, &held.command, &held.principal, held.timings)
                    .await
            }
            Err(error) => self.unsent(&held.group_id, &held.command, Some(error)),
        }
    }
}
