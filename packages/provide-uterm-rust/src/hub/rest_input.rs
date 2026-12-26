// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input of the holder of a REST lease, judged by the same policy as a
//! browser's (see `browser_input`).
//!
//! The reference delivers it unjudged, which makes the policy a suggestion:
//! whoever may take a session over may type what it forbids. What differs from
//! a browser is only how the caller hears of it, and that nothing is kept while
//! an approval is pending: a request gets an answer, so its caller can wait.

use serde_json::json;

use super::approvals::{ApprovalAddError, ApprovalRequest, ApprovalStatus};
use super::encode::object;
use super::errors::{HubError, OwnedInputDenied};
use super::ext::{PolicyAction, PolicyContext, PolicyDecision};
use super::models::WorkerTermState;
use super::semantics::split_commands;
use super::socket::BrowserConn;
use super::store::buffer_line;
use super::termhub::TermHub;

/// What the holder of a REST lease has typed and is not delivered yet.
#[derive(Debug, Clone, Default)]
pub(super) struct RestInput {
    /// The lease it was typed under. Another one starts afresh.
    hijack_id: String,
    /// The line so far.
    line: String,
    /// The revision of the approval request being waited for.
    parked: Option<u64>,
}

/// What became of input sent under a REST lease.
#[derive(Debug, Clone, PartialEq)]
pub enum RestInputOutcome {
    /// This was delivered: the keys, after what was buffered before.
    Sent(String),
    /// Kept until the line is complete. Only with a policy.
    Buffered,
    /// The policy forbids this part of it.
    Blocked(String),
    /// Waiting for approval.
    Held {
        /// The approval request.
        request_id: String,
        /// Wall time it lapses.
        expires_at: f64,
    },
    /// Not taken: earlier input waits for approval.
    Waiting,
    /// Not taken: the line is too long, and what was buffered of it is gone.
    TooLong,
}

/// Why input sent under a REST lease was not taken.
#[derive(Debug, thiserror::Error)]
pub enum RestInputError {
    /// The lease or the worker is gone.
    #[error(transparent)]
    Denied(#[from] OwnedInputDenied),
    /// The policy gave no answer, or its approval request cannot be filed.
    #[error(transparent)]
    Hub(#[from] HubError),
}

impl TermHub {
    /// Delivers `keys` for the holder of REST lease `hijack_id`, if the policy
    /// lets `sender` type them.
    ///
    /// # Errors
    /// When the lease is gone, the worker cannot be reached or the policy gives
    /// no answer. Nothing was delivered then.
    pub async fn submit_rest_input(
        &self,
        worker_id: &str,
        hijack_id: &str,
        sender: &BrowserConn,
        keys: &str,
    ) -> Result<RestInputOutcome, RestInputError> {
        if self.is_no_op_policy_gate() {
            return self.forward_rest(worker_id, hijack_id, keys).await;
        }
        let max_chars = self.config().max_buffer_chars;
        let has_partial_line = self.with_rest_input(worker_id, hijack_id, |input, _| {
            let is_free = input.parked.is_none();
            is_free.then_some(!input.line.is_empty())
        })?;
        let Some(has_partial_line) = has_partial_line else {
            return Ok(RestInputOutcome::Waiting);
        };
        let context = self.prepare_policy_context(sender, worker_id, Some("input"));
        let context = context.await.map_err(HubError::from)?;
        let lease = (worker_id, hijack_id);
        if !keys.contains(['\r', '\n']) && !has_partial_line {
            if let Some(stopped) = self.stop_rest(lease, (keys, keys), &context).await? {
                return Ok(stopped);
            }
        }
        let buffered = self.with_rest_input(worker_id, hijack_id, |input, _| {
            let line = buffer_line(&mut input.line, keys, max_chars);
            line.ok_or(input.line.is_empty())
        })?;
        let command = match buffered {
            Ok(command) => command,
            Err(true) => return Ok(RestInputOutcome::TooLong),
            Err(false) => return Ok(RestInputOutcome::Buffered),
        };
        let mut parts = split_commands(&command);
        if parts.len() <= 1 {
            parts = vec![command.as_str()];
        }
        for part in parts {
            if let Some(stopped) = self.stop_rest(lease, (part, &command), &context).await? {
                return Ok(stopped);
            }
        }
        self.forward_rest(worker_id, hijack_id, &command).await
    }

    async fn forward_rest(
        &self,
        worker_id: &str,
        hijack_id: &str,
        data: &str,
    ) -> Result<RestInputOutcome, RestInputError> {
        let msg = object(json!({"type": "input", "data": data, "ts": self.wall()}));
        self.send_rest_owned_input(worker_id, hijack_id, &msg)
            .await?;
        Ok(RestInputOutcome::Sent(data.to_owned()))
    }

    /// Has the gate judge `part` and, unless it allows it, holds the whole
    /// command or refuses it.
    async fn stop_rest(
        &self,
        (worker_id, hijack_id): (&str, &str),
        (part, command): (&str, &str),
        context: &PolicyContext,
    ) -> Result<Option<RestInputOutcome>, RestInputError> {
        let decision = self.judge(part, context).await?;
        match decision.action {
            PolicyAction::Allow => Ok(None),
            PolicyAction::Deny => {
                Self::log().debug(&format!("input_blocked_by_policy worker_id={worker_id}"));
                Ok(Some(RestInputOutcome::Blocked(part.to_owned())))
            }
            PolicyAction::Hold => {
                let request = self.approval_request(worker_id, command, &decision, context);
                self.park_rest(hijack_id, request).await.map(Some)
            }
        }
    }

    /// Files `request` and has the lease wait for it.
    async fn park_rest(
        &self,
        hijack_id: &str,
        request: ApprovalRequest,
    ) -> Result<RestInputOutcome, RestInputError> {
        let worker_id = request.worker_id.clone();
        let (request_id, expires_at) = (request.id.clone(), request.expires_at);
        let parked = self.with_rest_input(&worker_id, hijack_id, |input, generation| {
            if input.parked.is_some() {
                return Ok(false);
            }
            let request = ApprovalRequest {
                origin_generation: Some(generation),
                ..request
            };
            input.parked = Some(self.file(request)?);
            Ok(true)
        })?;
        if !parked.map_err(RestInputError::Hub)? {
            return Ok(RestInputOutcome::Waiting);
        }
        if let Some(filed) = self.approvals().get(&request_id) {
            self.announce_hold(&filed).await;
        }
        Ok(RestInputOutcome::Held {
            request_id,
            expires_at,
        })
    }

    /// An undecided request about `command`, from nowhere yet.
    pub(super) fn approval_request(
        &self,
        worker_id: &str,
        command: &str,
        decision: &PolicyDecision,
        submitter: &PolicyContext,
    ) -> ApprovalRequest {
        let given = decision.request_id.clone().filter(|id| !id.is_empty());
        let created_at = self.wall();
        let timeout_s = u32::try_from(decision.timeout_s.max(0)).unwrap_or(u32::MAX);
        ApprovalRequest {
            id: given.unwrap_or_else(|| self.new_id()),
            worker_id: worker_id.to_owned(),
            submitter_id: submitter.client_id.clone(),
            submitter_tenant_id: submitter.tenant_id.clone(),
            command: command.to_owned(),
            status: ApprovalStatus::Pending,
            created_at,
            expires_at: created_at + f64::from(timeout_s),
            group_id: None,
            is_fanout: false,
            worker_ids: Vec::new(),
            revision: 0,
            origin_browser: None,
            origin_generation: None,
        }
    }

    /// Stores a request, returning its revision.
    pub(super) fn file(&self, request: ApprovalRequest) -> Result<u64, HubError> {
        self.approvals().add(request).map_err(|error| match error {
            ApprovalAddError::DuplicateId => HubError::ApprovalDuplicateId,
            ApprovalAddError::Full => HubError::ApprovalCapacity,
        })
    }

    /// The lease that waits for the approval `revision`.
    pub(super) fn rest_lease_parked_for(&self, worker_id: &str, revision: u64) -> Option<String> {
        let state = self.registry.lock();
        let input = &state.workers.get(worker_id)?.rest_input;
        (input.parked == Some(revision)).then(|| input.hijack_id.clone())
    }

    /// Ends the wait for the approval `revision`.
    pub(super) fn release_rest_parked(&self, worker_id: &str, revision: u64) {
        let mut state = self.registry.lock();
        let input = state
            .workers
            .get_mut(worker_id)
            .map(|st| &mut st.rest_input);
        if let Some(input) = input.filter(|input| input.parked == Some(revision)) {
            input.parked = None;
        }
    }

    /// Runs `step` on the pending input of the live lease `hijack_id`, with the
    /// ownership generation.
    fn with_rest_input<T>(
        &self,
        worker_id: &str,
        hijack_id: &str,
        step: impl FnOnce(&mut RestInput, u64) -> T,
    ) -> Result<T, OwnedInputDenied> {
        let now = self.monotonic();
        let mut state = self.registry.lock();
        let st = state.workers.get_mut(worker_id);
        let st = st.filter(|st| holds_rest_lease(st, hijack_id, now));
        let st = st.ok_or(OwnedInputDenied::InvalidHijack)?;
        if st.rest_input.hijack_id != hijack_id {
            st.rest_input = RestInput {
                hijack_id: hijack_id.to_owned(),
                ..RestInput::default()
            };
        }
        Ok(step(&mut st.rest_input, st.ownership_generation))
    }
}

/// Whether `hijack_id` is the live REST lease.
pub(super) fn holds_rest_lease(st: &WorkerTermState, hijack_id: &str, now: f64) -> bool {
    let lease = st.hijack_session.as_ref();
    lease.is_some_and(|lease| lease.is_held_by(hijack_id) && lease.is_live(now))
}
