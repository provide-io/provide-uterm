// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What happens to a keystroke: ownership, policy, delivery (Python
//! `routes/browser_handlers.py` `_handle_input`, Go
//! `hub/approvals_resolve.go`).

use serde_json::json;

use super::approvals::{ApprovalAddError, ApprovalRequest, ApprovalStatus};
use super::encode::{encode_error, object};
use super::errors::{HubError, OwnedInputDenied};
use super::eventbus::Event;
use super::ext::{PolicyAction, PolicyContext, PolicyDecision};
use super::input_reservation::ReservedWorker;
use super::router_broadcast::send_to_browser;
use super::semantics::split_commands;
use super::socket::BrowserConn;
use super::store::longer_than;
use super::termhub::TermHub;

/// Characters of delivered input kept in the event ring.
const EVENT_KEYS_CHARS: usize = 120;

/// What became of input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOutcome {
    /// It was empty.
    Ignored,
    /// Kept until the line is complete or an approval is decided.
    Buffered,
    /// Too long, or refused by policy. The browser was told.
    Blocked,
    /// The browser may not type.
    InvalidOwner,
    /// Waiting for approval.
    Held,
    /// The gate reused an approval id, or too many wait. The browser was told.
    Collision,
    /// Delivered to the worker.
    Sent,
    /// The worker is gone. The browser was told.
    SendFailed,
}

/// Whether input was kept for a parked browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldOutcome {
    /// The browser is not waiting for an approval.
    NotParked,
    /// Kept.
    Held,
    /// Dropped, the buffer being full.
    TooLong,
}

/// How checked input reaches the worker.
#[derive(Clone, Copy)]
pub(super) enum Route<'a> {
    /// By reserving it, if ownership is still of this generation.
    Fresh(u64),
    /// Over a reservation the caller has, taken under this generation.
    Reserved(u64, &'a ReservedWorker),
}

impl Route<'_> {
    fn generation(self) -> u64 {
        match self {
            Self::Fresh(generation) | Self::Reserved(generation, _) => generation,
        }
    }
}

impl TermHub {
    /// Whether no gate judges input.
    #[must_use]
    pub fn is_no_op_policy_gate(&self) -> bool {
        self.config().policy_gate.is_none()
    }

    /// Whether `ws` waits for an approval decision.
    #[must_use]
    pub fn is_browser_parked(&self, ws: &BrowserConn) -> bool {
        let state = self.registry.lock();
        state.browsers.get(ws).is_some_and(|r| r.parked.is_some())
    }

    /// Keeps input of a browser that waits for an approval, in one step with
    /// checking that it still does.
    #[must_use]
    pub fn try_hold_browser_input(&self, ws: &BrowserConn, data: &str) -> HoldOutcome {
        let max_chars = self.config().max_buffer_chars;
        let mut state = self.registry.lock();
        let Some(record) = state.browsers.get_mut(ws).filter(|r| r.parked.is_some()) else {
            return HoldOutcome::NotParked;
        };
        let before = record.hold.len();
        record.hold.push_str(data);
        if longer_than(&record.hold, max_chars) {
            record.hold.truncate(before);
            return HoldOutcome::TooLong;
        }
        HoldOutcome::Held
    }

    /// Asks the gate about input of `ws`.
    ///
    /// # Errors
    /// When the gate or identity provider fails: do not forward the input then.
    pub async fn intercept_browser_input(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        data: &str,
    ) -> Result<PolicyDecision, HubError> {
        let context = self
            .prepare_policy_context(ws, worker_id, Some("input"))
            .await?;
        self.judge(data, &context).await
    }

    async fn judge(&self, data: &str, context: &PolicyContext) -> Result<PolicyDecision, HubError> {
        match &self.config().policy_gate {
            Some(gate) => Ok(gate.intercept_input(data, context).await?),
            None => Ok(PolicyDecision::allow()),
        }
    }

    /// Holds `command` for approval as `decision` says: files a request, parks
    /// `ws` and tells the browsers. `generation` is the ownership generation the
    /// command was typed under. Returns the request id.
    ///
    /// # Errors
    /// When ownership has changed since, or the request cannot be filed.
    pub async fn park_browser_for_approval(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        command: &str,
        decision: &PolicyDecision,
        generation: u64,
    ) -> Result<String, HubError> {
        let context = self
            .prepare_policy_context(ws, worker_id, Some("input"))
            .await?;
        let (request_id, notice) = self.park(
            worker_id,
            ws,
            command,
            decision,
            generation,
            context.client_id,
        )?;
        self.announce_pending(worker_id, &notice).await;
        Ok(request_id)
    }

    pub(super) async fn announce_pending(&self, worker_id: &str, notice: &Event) {
        // Not terminal content, so no policy is asked; the request stands
        // whoever gets to know of it.
        let _ = self.broadcast(worker_id, notice).await;
    }

    /// Files the request and parks the browser, returning the request id and
    /// the frame that announces it.
    fn park(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        command: &str,
        decision: &PolicyDecision,
        generation: u64,
        submitter_id: String,
    ) -> Result<(String, Event), HubError> {
        let request_id = decision
            .request_id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| self.new_id());
        let created_at = self.wall();
        let timeout_s = u32::try_from(decision.timeout_s.max(0)).unwrap_or(u32::MAX);
        let expires_at = created_at + f64::from(timeout_s);
        let request = ApprovalRequest {
            id: request_id.clone(),
            worker_id: worker_id.to_owned(),
            submitter_id,
            command: command.to_owned(),
            status: ApprovalStatus::Pending,
            created_at,
            expires_at,
            group_id: None,
            is_fanout: false,
            revision: 0,
            origin_browser: Some(ws.clone()),
            origin_generation: Some(generation),
        };
        let now = self.monotonic();
        {
            let mut state = self.registry.lock();
            let state = &mut *state;
            let may_type = state.workers.get(worker_id).is_some_and(|st| {
                st.ownership_generation == generation
                    && st.browsers.contains_key(ws)
                    && st.can_send_input(ws, now)
            });
            let record = state.browsers.get_mut(ws).filter(|_| may_type);
            let record = record.ok_or(HubError::ApprovalOwnershipInvalid)?;
            let revision = self.approvals().add(request).map_err(|e| match e {
                ApprovalAddError::DuplicateId => HubError::ApprovalDuplicateId,
                ApprovalAddError::Full => HubError::ApprovalCapacity,
            })?;
            record.parked = Some(revision);
        }
        let notice = object(json!({
            "type": "approval_pending",
            "command": command,
            "request_id": request_id,
            "expires_at": expires_at,
        }));
        Ok((request_id, notice))
    }

    /// Takes the input held for the approval `revision`. When there is none the
    /// browser is released, in the same step.
    pub(super) fn take_held_input(&self, ws: &BrowserConn, revision: u64) -> Option<String> {
        let mut state = self.registry.lock();
        let record = state.browsers.get_mut(ws)?;
        if record.parked != Some(revision) {
            return None;
        }
        if record.hold.is_empty() {
            record.parked = None;
            return None;
        }
        Some(std::mem::take(&mut record.hold))
    }

    /// Releases a browser parked for the approval `revision` and drops what it
    /// typed meanwhile.
    pub(super) fn release_parked(&self, ws: &BrowserConn, revision: u64) {
        let mut state = self.registry.lock();
        if let Some(record) = state.browsers.get_mut(ws) {
            if record.parked == Some(revision) {
                record.parked = None;
                record.hold.clear();
            }
        }
    }

    async fn tell(&self, ws: &BrowserConn, message: &str) {
        // The route of a dead browser notices on its own.
        let _ = send_to_browser(ws, &encode_error(message)).await;
    }

    /// Takes one input frame of `ws` through everything between the browser and
    /// the worker: buffering while it waits for an approval, the ownership
    /// check, the length limit, the policy gate and delivery.
    ///
    /// With a gate, input is delivered line by line, and each command of a line
    /// is judged by itself.
    ///
    /// # Errors
    /// When the gate or identity provider fails. The input is then dropped.
    pub async fn submit_browser_input(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        data: &str,
    ) -> Result<InputOutcome, HubError> {
        if data.is_empty() {
            return Ok(InputOutcome::Ignored);
        }
        match self.try_hold_browser_input(ws, data) {
            HoldOutcome::NotParked => {}
            HoldOutcome::Held => return Ok(InputOutcome::Buffered),
            HoldOutcome::TooLong => {
                self.tell(ws, "Input too long.").await;
                return Ok(InputOutcome::Blocked);
            }
        }
        match self.browser_input_fence(worker_id, ws) {
            Some(generation) => {
                self.process_input(worker_id, ws, data, Route::Fresh(generation))
                    .await
            }
            None => Ok(InputOutcome::InvalidOwner),
        }
    }

    pub(super) async fn process_input(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        data: &str,
        route: Route<'_>,
    ) -> Result<InputOutcome, HubError> {
        if longer_than(data, self.max_input_chars()) {
            self.tell(ws, "Input too long.").await;
            return Ok(InputOutcome::Blocked);
        }
        if self.is_no_op_policy_gate() {
            return Ok(self.forward(worker_id, ws, data, route).await);
        }
        let context = self
            .prepare_policy_context(ws, worker_id, Some("input"))
            .await?;
        let is_complete = data.contains(['\r', '\n']);
        if !is_complete && !self.has_partial_line(ws) {
            if let Some(stopped) = self
                .stop_input(worker_id, ws, (data, data), &context, route)
                .await?
            {
                return Ok(stopped);
            }
        }
        let Some(command) = self.buffer_and_get_command(ws, data) else {
            return Ok(InputOutcome::Buffered);
        };
        let mut parts = split_commands(&command);
        if parts.len() <= 1 {
            parts = vec![command.as_str()];
        }
        for part in parts {
            if let Some(stopped) = self
                .stop_input(worker_id, ws, (part, &command), &context, route)
                .await?
            {
                return Ok(stopped);
            }
        }
        Ok(self.forward(worker_id, ws, &command, route).await)
    }

    /// Has the gate judge `part` and, unless it allows it, holds the whole
    /// command or refuses it.
    async fn stop_input(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        (part, command): (&str, &str),
        context: &PolicyContext,
        route: Route<'_>,
    ) -> Result<Option<InputOutcome>, HubError> {
        let decision = self.judge(part, context).await?;
        match decision.action {
            PolicyAction::Allow => Ok(None),
            PolicyAction::Deny => {
                Self::log().debug(&format!("input_blocked_by_policy worker_id={worker_id}"));
                self.tell(ws, &format!("Command part blocked by policy: {part}"))
                    .await;
                Ok(Some(InputOutcome::Blocked))
            }
            PolicyAction::Hold => {
                let submitter = context.client_id.clone();
                let generation = route.generation();
                let parked = self.park(worker_id, ws, command, &decision, generation, submitter);
                Ok(Some(match parked {
                    Ok((_, notice)) => {
                        match route {
                            Route::Fresh(_) => self.announce_pending(worker_id, &notice).await,
                            Route::Reserved(_, reserved) => reserved.defer(notice),
                        }
                        InputOutcome::Held
                    }
                    Err(HubError::ApprovalOwnershipInvalid) => InputOutcome::InvalidOwner,
                    Err(HubError::ApprovalDuplicateId) => {
                        self.tell(ws, "Approval request ID collision.").await;
                        InputOutcome::Collision
                    }
                    Err(HubError::ApprovalCapacity) => {
                        self.tell(ws, "Too many approval requests.").await;
                        InputOutcome::Collision
                    }
                    Err(error) => return Err(error),
                }))
            }
        }
    }

    async fn forward(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
        data: &str,
        route: Route<'_>,
    ) -> InputOutcome {
        let msg = object(json!({"type": "input", "data": data, "ts": self.wall()}));
        let sent = match route {
            Route::Fresh(generation) => {
                self.send_browser_owned_input(worker_id, ws, Some(generation), &msg)
                    .await
            }
            Route::Reserved(_, reserved) => self.send_reserved(worker_id, reserved, &msg).await,
        };
        match sent {
            Ok(()) => {
                let keys: String = data.chars().take(EVENT_KEYS_CHARS).collect();
                let event = object(json!({"owner": "dashboard_ws", "keys": keys}));
                self.append_event(worker_id, "input_send", event);
                InputOutcome::Sent
            }
            Err(OwnedInputDenied::NotOwner) => InputOutcome::InvalidOwner,
            Err(_) => {
                self.tell(ws, "Worker connection lost.").await;
                InputOutcome::SendFailed
            }
        }
    }
}
