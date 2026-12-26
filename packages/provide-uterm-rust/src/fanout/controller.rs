// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The groups, and who may send to them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;

use super::approvals::{FanOutPolicyGate, Held};
use super::models::{FanOutGroup, FanOutResult};
use super::store::{FanOutStore, InMemoryFanOutStore};
use crate::hub::{
    compile_expect_regex, new_real_clock, ApprovalRequest, ApprovalStatus, BrowserConn, Event,
    EventBus, HubError, InMemoryApprovalStore, PolicyGateError, PrincipalRef, PromptRegexError,
    SharedClock, TermHub,
};
use crate::patterns::Flags;
use crate::serverauth::{Principal, ANONYMOUS};

/// Most members of a group, unless configured.
pub const DEFAULT_MAX_GROUP_SIZE: usize = 50;

/// Most groups kept at a time.
pub const MAX_GROUPS: usize = 1000;

/// Why a group was not created. The message is written for the caller.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GroupRejected {
    /// Too many members.
    #[error("Group size {size} exceeds max {max}")]
    TooLarge {
        /// Members asked for.
        size: usize,
        /// Members allowed.
        max: usize,
    },
    /// [`MAX_GROUPS`] groups exist.
    #[error("too many fan-out groups")]
    TooMany,
    /// The error pattern is too long, unsafe or invalid.
    #[error(transparent)]
    Pattern(#[from] PromptRegexError),
}

/// The two decisions made right before every dispatch.
#[async_trait]
pub trait FanOutAuthorizer: Send + Sync {
    /// Whether the caller is an admin of the whole server, not of one session.
    async fn is_global_admin(&self, principal: &Principal) -> bool;
    /// Whether the caller may have a member of its tenant typed into. An unknown
    /// member is `false`.
    async fn can_type_in(&self, principal: &Principal, worker_id: &str) -> bool;
}

/// What the controller needs from the hub.
#[async_trait]
pub trait FanOutHub: Send + Sync {
    /// Sends a frame to a worker; `false` if it was not delivered.
    async fn send_worker(&self, worker_id: &str, frame: &Event) -> bool;
    /// Sends a frame to the browsers watching a worker.
    ///
    /// # Errors
    ///
    /// The hub could not carry it out.
    async fn broadcast(&self, worker_id: &str, frame: &Event) -> Result<(), HubError>;
    /// Where the output of workers is published, if anywhere.
    fn event_bus(&self) -> Option<&EventBus>;
    /// Where held commands wait.
    fn approvals(&self) -> &InMemoryApprovalStore;
    /// A member's output as `reader` may read it.
    ///
    /// # Errors
    ///
    /// The output policy did not say. The reader must not be shown it then.
    async fn output_for(
        &self,
        worker_id: &str,
        output: String,
        reader: &Principal,
    ) -> Result<String, PolicyGateError>;
    /// Tells those who can decide about a held command that it waits.
    async fn announce_hold(&self, held: &ApprovalRequest);
    /// Tells the sessions a held command concerns what became of it.
    async fn announce_outcome(
        &self,
        held: &ApprovalRequest,
        status: ApprovalStatus,
        detail: Option<&str>,
    );
    /// The tenant of the session at that worker.
    async fn session_tenant(&self, worker_id: &str) -> Option<String>;
    /// Records an event.
    fn append_event(&self, worker_id: &str, event_type: &str, data: Event);
}

#[async_trait]
impl FanOutHub for TermHub {
    async fn send_worker(&self, worker_id: &str, frame: &Event) -> bool {
        self.send_worker(worker_id, frame, None).await
    }

    async fn broadcast(&self, worker_id: &str, frame: &Event) -> Result<(), HubError> {
        self.broadcast(worker_id, frame).await
    }

    fn event_bus(&self) -> Option<&EventBus> {
        self.event_bus().map(AsRef::as_ref)
    }

    fn approvals(&self) -> &InMemoryApprovalStore {
        self.approvals()
    }

    async fn output_for(
        &self,
        worker_id: &str,
        output: String,
        reader: &Principal,
    ) -> Result<String, PolicyGateError> {
        let reader = PrincipalRef::Principal(reader.into());
        let reader = BrowserConn::recipient(Some(reader));
        let output = [output];
        let shown = self.redact_texts_for_recipient(worker_id, &output, &reader);
        Ok(shown.await?.concat())
    }

    async fn announce_hold(&self, held: &ApprovalRequest) {
        self.announce_fanout_hold(held).await;
    }

    async fn announce_outcome(
        &self,
        held: &ApprovalRequest,
        status: ApprovalStatus,
        detail: Option<&str>,
    ) {
        self.announce_outcome(held, status, detail).await;
    }

    async fn session_tenant(&self, worker_id: &str) -> Option<String> {
        self.session_tenant(worker_id).await
    }

    fn append_event(&self, worker_id: &str, event_type: &str, data: Event) {
        self.append_event(worker_id, event_type, data);
    }
}

/// Configuration of a [`FanOutController`].
#[derive(Clone)]
pub struct FanOutControllerConfig {
    /// Where groups are kept.
    pub store: Arc<dyn FanOutStore>,
    /// Judges callers and members. Without one nothing is ever sent.
    pub authorizer: Option<Arc<dyn FanOutAuthorizer>>,
    /// Judges commands; `None` allows them all.
    pub policy_gate: Option<Arc<dyn FanOutPolicyGate>>,
    /// Most members of a group.
    pub max_group_size: usize,
    /// Whether a group may name sessions that do not exist yet. Read by the
    /// route that creates groups.
    pub allow_unknown_members: bool,
    /// Time source.
    pub clock: SharedClock,
}

impl Default for FanOutControllerConfig {
    fn default() -> Self {
        Self {
            store: Arc::new(InMemoryFanOutStore::new()),
            authorizer: None,
            policy_gate: None,
            max_group_size: DEFAULT_MAX_GROUP_SIZE,
            allow_unknown_members: false,
            clock: new_real_clock(),
        }
    }
}

impl std::fmt::Debug for FanOutControllerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FanOutControllerConfig")
            .finish_non_exhaustive()
    }
}

/// Keeps the groups and sends commands to them. A clone is the same
/// controller.
#[derive(Clone)]
pub struct FanOutController {
    pub(super) hub: Arc<dyn FanOutHub>,
    pub(super) config: Arc<FanOutControllerConfig>,
    /// Held commands by approval request id.
    pub(super) held: Arc<Mutex<HashMap<String, Held>>>,
}

impl std::fmt::Debug for FanOutController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FanOutController").finish_non_exhaustive()
    }
}

/// What dispatch may act on: the group with the members the caller may read
/// right now, and the others.
pub(super) struct Snapshot {
    pub(super) group: FanOutGroup,
    pub(super) refused: Vec<String>,
}

impl FanOutController {
    /// A controller on `hub`. It stays subscribed to the hub's approvals, so
    /// make one per hub.
    pub fn new(hub: Arc<dyn FanOutHub>, config: FanOutControllerConfig) -> Self {
        let controller = Self {
            hub,
            config: Arc::new(config),
            held: Arc::default(),
        };
        controller.forget_expired_holds();
        controller
    }

    pub(super) fn held(&self) -> MutexGuard<'_, HashMap<String, Held>> {
        // Every critical section is a single map operation, so a poisoned
        // lock holds consistent data.
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn log() -> provide_telemetry::Logger {
        provide_telemetry::get_logger(Some("uterm.fanout"))
    }

    /// Whether access can be judged at all. Without that, nobody may be
    /// admitted to a group either.
    #[must_use]
    pub fn authorization_ready(&self) -> bool {
        self.config.authorizer.is_some()
    }

    /// See [`FanOutControllerConfig::allow_unknown_members`].
    #[must_use]
    pub fn allow_unknown_members(&self) -> bool {
        self.config.allow_unknown_members
    }

    /// Checks and stores a new group for `creator`, and returns its id. The
    /// caller has checked that `creator` may read the members. Here as below,
    /// people are named as [`Principal::person`] does.
    ///
    /// # Errors
    ///
    /// [`GroupRejected`], with a message for the caller.
    pub fn create_group(
        &self,
        mut group: FanOutGroup,
        creator: &str,
    ) -> Result<String, GroupRejected> {
        let (size, max) = (group.worker_ids.len(), self.config.max_group_size);
        if size > max {
            return Err(GroupRejected::TooLarge { size, max });
        }
        compile_expect_regex(group.error_pattern.as_deref(), Flags::NONE)?;
        if self.config.store.count() >= MAX_GROUPS {
            return Err(GroupRejected::TooMany);
        }
        creator.clone_into(&mut group.created_by);
        let id = group.group_id.clone();
        self.config.store.save(group);
        Ok(id)
    }

    /// Deletes a group `person` can see; the route admits its creator only.
    pub fn delete_group(&self, group_id: &str, person: &str) {
        if self.get_group(group_id, person).is_some() {
            self.config.store.delete(group_id);
        }
    }

    /// The group, if `person` made it or was granted it.
    #[must_use]
    pub fn get_group(&self, group_id: &str, person: &str) -> Option<FanOutGroup> {
        let group = self.config.store.get(group_id)?;
        group.is_visible_to(person).then_some(group)
    }

    /// The groups `person` made or was granted.
    #[must_use]
    pub fn list_groups(&self, person: &str) -> Vec<FanOutGroup> {
        self.config.store.list_for_principal(person)
    }

    /// Shares a group with `grantee`; only its creator can. `false` if nothing
    /// was shared.
    #[must_use]
    pub fn grant_access(&self, group_id: &str, grantee: &str, creator: &str) -> bool {
        self.config.store.grant_access(group_id, grantee, creator)
    }

    /// A result that says why nothing was sent.
    pub(super) fn unsent(
        &self,
        group_id: &str,
        command: &str,
        error: Option<&str>,
    ) -> FanOutResult {
        FanOutResult {
            group_id: group_id.to_owned(),
            send_id: uuid::Uuid::new_v4().simple().to_string(),
            command: command.to_owned(),
            sent_at: self.config.clock.wall(),
            results: Vec::new(),
            divergent_sessions: Vec::new(),
            failed_sessions: Vec::new(),
            error: error.map(str::to_owned),
            approval_required: false,
            approval_id: None,
        }
    }

    /// Judges the caller and every member as of now.
    ///
    /// # Errors
    ///
    /// Why nothing may be sent, for the caller.
    pub(super) async fn authorize(
        &self,
        group_id: &str,
        principal: &Principal,
    ) -> Result<Snapshot, &'static str> {
        if matches!(principal.subject_id.as_str(), "" | ANONYMOUS) {
            return Err("authenticated principal required");
        }
        let Some(authorizer) = &self.config.authorizer else {
            return Err("fan-out authorization is unavailable");
        };
        if !authorizer.is_global_admin(principal).await {
            return Err("global admin role required");
        }
        let mut group = self
            .get_group(group_id, &principal.person())
            .ok_or("fan-out group not found")?;
        let mut refused = Vec::new();
        let mut allowed = Vec::with_capacity(group.worker_ids.len());
        for worker_id in group.worker_ids {
            if authorizer.can_type_in(principal, &worker_id).await {
                allowed.push(worker_id);
            } else {
                refused.push(worker_id);
            }
        }
        group.worker_ids = allowed;
        Ok(Snapshot { group, refused })
    }
}
