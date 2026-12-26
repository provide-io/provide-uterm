// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a principal may do.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use super::principal::Principal;
use super::revocation::Revocations;
use super::roles::Role;
use crate::pycompat::strip;
use crate::serverconfig::{
    ConnectionProfile, ProfileVisibility, SessionDefinition, Visibility,
    ADMIN_ONLY_CONNECTOR_TYPES, HOST_CONNECTOR_TYPES,
};

/// One thing a role can allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// See a session's terminal.
    SessionRead,
    /// See its recording.
    RecordingRead,
    /// Make a session.
    SessionCreate,
    /// Start or stop its connector.
    SessionConnect,
    /// Change its input mode.
    SessionMode,
    /// Clear its screen.
    SessionClear,
    /// Change its settings.
    SessionUpdate,
    /// Delete it.
    SessionDelete,
    /// Take its input over.
    SessionHijack,
    /// See the graphical targets.
    TargetRead,
    /// Change the graphical targets.
    TargetManage,
    /// Attach to a graphical session.
    GraphicalAttach,
}

impl Capability {
    /// Every capability.
    pub const ALL: [Self; 12] = [
        Self::SessionRead,
        Self::RecordingRead,
        Self::SessionCreate,
        Self::SessionConnect,
        Self::SessionMode,
        Self::SessionClear,
        Self::SessionUpdate,
        Self::SessionDelete,
        Self::SessionHijack,
        Self::TargetRead,
        Self::TargetManage,
        Self::GraphicalAttach,
    ];

    /// The capability's name in scopes and webhook requests.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionRead => "session.read",
            Self::RecordingRead => "session.recording.read",
            Self::SessionCreate => "session.control.create",
            Self::SessionConnect => "session.control.connect",
            Self::SessionMode => "session.control.mode",
            Self::SessionClear => "session.control.clear",
            Self::SessionUpdate => "session.control.update",
            Self::SessionDelete => "session.control.delete",
            Self::SessionHijack => "session.control.hijack",
            Self::TargetRead => "graphical.target.read",
            Self::TargetManage => "graphical.target.manage",
            Self::GraphicalAttach => "graphical.session.attach",
        }
    }

    /// The least role that has the capability.
    #[must_use]
    pub const fn minimum_role(self) -> Role {
        match self {
            Self::SessionRead | Self::RecordingRead | Self::TargetRead => Role::Viewer,
            Self::SessionDelete | Self::SessionHijack => Role::Admin,
            _ => Role::Operator,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Capability {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, ()> {
        let mut all = Self::ALL.into_iter();
        all.find(|one| one.as_str() == name).ok_or(())
    }
}

/// Decides what principals may do. A provider that cannot decide says no.
#[async_trait]
pub trait AuthorizationProvider: Send + Sync {
    /// Everything `principal` may do somewhere.
    async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability>;
    /// Whether `principal` holds `capability`.
    async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool;
    /// Whether `principal` administers the whole server.
    async fn is_admin(&self, principal: &Principal) -> bool;
    /// Whether `session` is `principal`'s own.
    async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool;
    /// Whether `principal` may watch `session`.
    async fn can_read_session(&self, principal: &Principal, session: &SessionDefinition) -> bool;
    /// Whether `principal` may read `session`'s recording.
    async fn can_read_recording(&self, principal: &Principal, session: &SessionDefinition) -> bool;
    /// Whether `principal` may make sessions.
    async fn can_create_session(&self, principal: &Principal) -> bool;
    /// Whether `principal` may do `action` to `session`.
    async fn can_mutate_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
        action: Capability,
    ) -> bool;
    /// Whether `principal` may use `profile`.
    async fn can_read_profile(&self, principal: &Principal, profile: &ConnectionProfile) -> bool;
    /// Whether `principal` may change or delete `profile`.
    async fn can_mutate_profile(&self, principal: &Principal, profile: &ConnectionProfile) -> bool;
    /// The role `principal`'s browser gets in `session`.
    async fn resolve_browser_role(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> Role;
}

/// The built-in rules: roles, scopes, ownership and session visibility.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalAuthorizationProvider;

impl LocalAuthorizationProvider {
    fn capabilities(principal: &Principal) -> BTreeSet<Capability> {
        let scopes = &principal.scopes;
        let unscoped = scopes.is_empty() || scopes.contains("*");
        let highest = principal.roles.last();
        Capability::ALL
            .into_iter()
            .filter(|one| highest.is_some_and(|role| *role >= one.minimum_role()))
            .filter(|one| unscoped || scopes.contains(one.as_str()))
            .collect()
    }

    fn admin(principal: &Principal) -> bool {
        principal.roles.contains(&Role::Admin) && principal.admin_session_scope.is_none()
    }

    /// An admin of everything, or of this session alone.
    fn admin_for(principal: &Principal, session: &SessionDefinition) -> bool {
        let scope = principal.admin_session_scope.as_ref();
        principal.roles.contains(&Role::Admin)
            && scope.is_none_or(|scope| *scope == session.session_id)
    }

    fn owner(principal: &Principal, session: &SessionDefinition) -> bool {
        session.owner.as_ref() == Some(&principal.subject_id)
            && session.tenant_id == principal.tenant_id
    }

    fn reads(principal: &Principal, session: &SessionDefinition) -> bool {
        Self::capabilities(principal).contains(&Capability::SessionRead)
            && (Self::admin_for(principal, session)
                || Self::owner(principal, session)
                || is_share_grant(&principal.subject_id, &session.session_id)
                || match session.visibility {
                    Visibility::Public => true,
                    Visibility::Operator => principal.roles.contains(&Role::Operator),
                    Visibility::Private => false,
                })
    }

    fn mutates(principal: &Principal, session: &SessionDefinition, action: Capability) -> bool {
        Self::capabilities(principal).contains(&action)
            && (Self::admin_for(principal, session) || Self::owner(principal, session))
    }
}

/// Whether a subject is a share link's of this session.
pub(super) fn is_share_grant(subject: &str, session_id: &str) -> bool {
    subject
        .strip_prefix("share:")
        .and_then(|rest| rest.strip_prefix(session_id))
        .is_some_and(|rest| rest.starts_with(':'))
}

#[async_trait]
impl AuthorizationProvider for LocalAuthorizationProvider {
    async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability> {
        Self::capabilities(principal)
    }

    async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool {
        Self::capabilities(principal).contains(&capability)
    }

    async fn is_admin(&self, principal: &Principal) -> bool {
        Self::admin(principal)
    }

    async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        Self::owner(principal, session)
    }

    async fn can_read_session(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        Self::reads(principal, session)
    }

    async fn can_read_recording(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        Self::reads(principal, session)
            && Self::capabilities(principal).contains(&Capability::RecordingRead)
    }

    async fn can_create_session(&self, principal: &Principal) -> bool {
        Self::capabilities(principal).contains(&Capability::SessionCreate)
    }

    async fn can_mutate_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
        action: Capability,
    ) -> bool {
        Self::mutates(principal, session, action)
    }

    async fn can_read_profile(&self, principal: &Principal, profile: &ConnectionProfile) -> bool {
        profile.owner == principal.subject_id
            || profile.visibility == ProfileVisibility::Shared
            || Self::admin(principal)
    }

    async fn can_mutate_profile(&self, principal: &Principal, profile: &ConnectionProfile) -> bool {
        profile.owner == principal.subject_id || Self::admin(principal)
    }

    async fn resolve_browser_role(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> Role {
        if !Self::reads(principal, session) {
            Role::Viewer
        } else if Self::mutates(principal, session, Capability::SessionHijack) {
            Role::Admin
        } else if principal.roles.contains(&Role::Operator) || Self::owner(principal, session) {
            Role::Operator
        } else {
            Role::Viewer
        }
    }
}

/// The server's authorization: a provider's decisions, less what the
/// share-viewer revocations take away.
///
/// The revocations are this process's own, like the tunnel tokens.
pub struct AuthorizationService {
    provider: Arc<dyn AuthorizationProvider>,
    pub(super) revocations: Mutex<Revocations>,
}

impl fmt::Debug for AuthorizationService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationService")
            .finish_non_exhaustive()
    }
}

impl Default for AuthorizationService {
    /// The built-in rules.
    fn default() -> Self {
        Self::new(Arc::new(LocalAuthorizationProvider))
    }
}

impl AuthorizationService {
    /// The decisions of `provider`.
    #[must_use]
    pub fn new(provider: Arc<dyn AuthorizationProvider>) -> Self {
        Self {
            provider,
            revocations: Mutex::default(),
        }
    }

    /// Whether `principal` holds exactly this role.
    #[must_use]
    pub fn has_role(&self, principal: &Principal, role: Role) -> bool {
        principal.roles.contains(&role)
    }

    /// Who judges `principal` by who they are.
    ///
    /// Nobody signed in when all there is is a tunnel link. That is no case for
    /// a policy engine: the local rules know nobody without a role.
    fn judge_of(&self, principal: &Principal) -> &dyn AuthorizationProvider {
        if principal.is_only_a_link() {
            &LocalAuthorizationProvider
        } else {
            &*self.provider
        }
    }

    /// See [`AuthorizationProvider::capabilities_for`].
    pub async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability> {
        self.judge_of(principal).capabilities_for(principal).await
    }

    /// See [`AuthorizationProvider::has_capability`].
    pub async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool {
        self.judge_of(principal)
            .has_capability(principal, capability)
            .await
    }

    /// See [`AuthorizationProvider::is_admin`].
    pub async fn is_admin(&self, principal: &Principal) -> bool {
        self.judge_of(principal).is_admin(principal).await
    }

    /// Whether `principal` may have to do with sessions of this kind at all.
    ///
    /// Some are for admins alone, whoever owns such a session and whatever its
    /// visibility, and no link opens one. Asked ahead of the provider, like a
    /// revoked viewer's cutoff, so that none can let anybody else in.
    pub async fn can_use_connector(&self, principal: &Principal, connector_type: &str) -> bool {
        if !ADMIN_ONLY_CONNECTOR_TYPES.contains(&strip(connector_type)) {
            return true;
        }
        !principal.is_only_a_link() && self.is_admin(principal).await
    }

    /// Whether `principal` may say what a session of this kind runs.
    ///
    /// Some reach the server's own machine. No tenant's admin may, nor that of
    /// one session, nor a link; and the provider can refuse somebody, but lets
    /// nobody else in.
    pub async fn can_set_up_connector(&self, principal: &Principal, connector_type: &str) -> bool {
        !HOST_CONNECTOR_TYPES.contains(&strip(connector_type))
            || (!principal.is_only_a_link()
                && principal.tenant_id.is_none()
                && LocalAuthorizationProvider::admin(principal)
                && self.is_admin(principal).await)
    }

    /// Whether `session` is of the tenant of `principal`, who reaches nothing of
    /// another.
    ///
    /// Asked ahead of the provider, so that none can let anybody else in. Without
    /// a tenant, an admin is one of the whole server, and a grant that names one
    /// session is good for it, whichever tenant that is of.
    pub async fn belongs(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        let tenant = session.tenant_id.as_deref();
        let is_granted = || principal.names_session(&session.session_id);
        self.is_within(principal, tenant, is_granted).await
    }

    /// As [`Self::belongs`], of a connection profile.
    pub async fn profile_belongs(
        &self,
        principal: &Principal,
        profile: &ConnectionProfile,
    ) -> bool {
        let tenant = profile.tenant_id.as_deref();
        self.is_within(principal, tenant, || false).await
    }

    async fn is_within(
        &self,
        principal: &Principal,
        tenant: Option<&str>,
        is_granted: impl FnOnce() -> bool + Send,
    ) -> bool {
        if principal.tenant_id.is_some() || tenant.is_none() {
            return principal.tenant_id.as_deref() == tenant;
        }
        is_granted() || self.is_admin(principal).await
    }

    /// Whether `principal` is in the session's tenant, or holds a link to the
    /// session.
    pub async fn reaches(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        for one in identities(principal) {
            if self.belongs(&one, session).await {
                return true;
            }
        }
        false
    }

    /// Whether the session is there for `principal`, who is told otherwise that
    /// there is none of that id.
    pub async fn can_know_of(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        session.visibility == Visibility::Public || self.reaches(principal, session).await
    }

    async fn may_deal_with(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        self.can_use_connector(principal, &session.connector_type)
            .await
            && self.belongs(principal, session).await
    }

    async fn may_deal_with_profile(
        &self,
        principal: &Principal,
        profile: &ConnectionProfile,
    ) -> bool {
        self.can_use_connector(principal, profile.connector_type.as_str())
            .await
            && self.profile_belongs(principal, profile).await
    }

    /// See [`AuthorizationProvider::is_owner`].
    pub async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        if !self.may_deal_with(principal, session).await {
            return false;
        }
        self.judge_of(principal).is_owner(principal, session).await
    }

    /// Whether `principal` may watch `session`, by who they are or by a tunnel
    /// link. A revoked share viewer may not, whatever the provider says.
    pub async fn can_read_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> bool {
        if !self
            .can_use_connector(principal, &session.connector_type)
            .await
        {
            return false;
        }
        for one in identities(principal) {
            if self.may_read_session(&one, session).await {
                return true;
            }
        }
        false
    }

    /// As [`Self::can_read_session`], by who they are alone.
    pub async fn can_read_session_without_link(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> bool {
        if !self
            .can_use_connector(principal, &session.connector_type)
            .await
        {
            return false;
        }
        match signed_in(principal) {
            Some(own) => self.may_read_session(&own, session).await,
            None => false,
        }
    }

    async fn may_read_session(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        // Whoever is not of its tenant may watch a public session.
        !self.share_viewer_revoked(principal, &session.session_id)
            && (session.visibility == Visibility::Public || self.belongs(principal, session).await)
            && self.provider.can_read_session(principal, session).await
    }

    /// Whether `principal` may read `session`'s recording, by who they are or
    /// by a tunnel link. A revoked share viewer may not, whatever the provider
    /// says.
    pub async fn can_read_recording(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> bool {
        if !self
            .can_use_connector(principal, &session.connector_type)
            .await
        {
            return false;
        }
        for one in identities(principal) {
            // Whoever is not of its tenant has no part in its past, public or not.
            if !self.share_viewer_revoked(&one, &session.session_id)
                && self.belongs(&one, session).await
                && self.provider.can_read_recording(&one, session).await
            {
                return true;
            }
        }
        false
    }

    /// See [`AuthorizationProvider::can_create_session`].
    pub async fn can_create_session(&self, principal: &Principal) -> bool {
        self.judge_of(principal).can_create_session(principal).await
    }

    /// Whether `principal` may do `action` to `session`, by who they are. A
    /// tunnel link counts for nothing here: see [`Self::can_drive_session`].
    pub async fn can_mutate_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
        action: Capability,
    ) -> bool {
        if !self.may_deal_with(principal, session).await {
            return false;
        }
        self.judge_of(principal)
            .can_mutate_session(principal, session, action)
            .await
    }

    /// Whether `principal` may do `action` at the session's terminal, by who
    /// they are or by a control link.
    ///
    /// For hijacking, typing and the input mode. Whatever outlives the link or
    /// is about the session itself is for [`Self::can_mutate_session`].
    pub async fn can_drive_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
        action: Capability,
    ) -> bool {
        if !self
            .can_use_connector(principal, &session.connector_type)
            .await
        {
            return false;
        }
        for one in identities(principal) {
            if self.can_mutate_session(&one, session, action).await {
                return true;
            }
        }
        false
    }

    /// See [`AuthorizationProvider::can_read_profile`].
    pub async fn can_read_profile(
        &self,
        principal: &Principal,
        profile: &ConnectionProfile,
    ) -> bool {
        if !self.may_deal_with_profile(principal, profile).await {
            return false;
        }
        self.judge_of(principal)
            .can_read_profile(principal, profile)
            .await
    }

    /// See [`AuthorizationProvider::can_mutate_profile`].
    pub async fn can_mutate_profile(
        &self,
        principal: &Principal,
        profile: &ConnectionProfile,
    ) -> bool {
        if !self.may_deal_with_profile(principal, profile).await {
            return false;
        }
        self.judge_of(principal)
            .can_mutate_profile(principal, profile)
            .await
    }

    /// The role `principal`'s browser gets in `session`: the higher one of a
    /// caller who signed in and holds a tunnel link besides.
    pub async fn resolve_browser_role(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> Role {
        if !self
            .can_use_connector(principal, &session.connector_type)
            .await
        {
            return Role::Viewer;
        }
        let mut highest = Role::Viewer;
        for one in identities(principal) {
            if self.belongs(&one, session).await {
                let role = self.provider.resolve_browser_role(&one, session).await;
                highest = highest.max(role);
            }
        }
        highest
    }
}

/// Whoever signed in, without a tunnel link they hold.
fn signed_in(principal: &Principal) -> Option<Cow<'_, Principal>> {
    if principal.link.is_none() {
        return Some(Cow::Borrowed(principal));
    }
    let own = || Principal {
        link: None,
        ..principal.clone()
    };
    (!principal.is_only_a_link()).then(|| Cow::Owned(own()))
}

/// Who the caller is, where a tunnel link counts: its holder, and whoever
/// signed in.
fn identities(principal: &Principal) -> impl Iterator<Item = Cow<'_, Principal>> {
    let link = principal.link.as_deref().map(Cow::Borrowed);
    link.into_iter().chain(signed_in(principal))
}
