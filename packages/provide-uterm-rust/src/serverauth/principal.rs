// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who a request is from.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::authorization::is_share_grant;
use super::request::AuthRequest;
use super::roles::Role;
use crate::people::identity_in;
use crate::pycompat::{dumps, DumpsOptions};
use crate::tunnel::hash_token;

/// The subject of an unauthenticated request.
pub const ANONYMOUS: &str = "anonymous";

/// An authenticated user, service or share link.
#[derive(Clone, PartialEq)]
pub struct Principal {
    /// The stable id of the subject.
    pub subject_id: String,
    /// The tenant, already in canonical form.
    pub tenant_id: Option<String>,
    /// The roles held.
    pub roles: BTreeSet<Role>,
    /// The capabilities the principal is narrowed to. Empty, or holding `*`,
    /// narrows nothing: the roles alone decide.
    pub scopes: BTreeSet<String>,
    /// The claims the identity was read from.
    pub claims: Map<String, Value>,
    /// A name for people to read.
    pub display_name: Option<String>,
    /// The one session an `admin` role is confined to.
    pub admin_session_scope: Option<String>,
    /// Whether this came from a tunnel share cookie, which has its own
    /// revocation.
    pub tunnel_share: bool,
    /// The principal of the tunnel link that the caller holds besides, for the
    /// session that the request is about. It is good for the terminal: reading
    /// it and, for a control link, driving it. Everything else is judged by who
    /// the caller is, so whatever does not ask about a link honours none.
    pub link: Option<Arc<Principal>>,
    /// The SSH gateway that vouched for the key they came with.
    pub gateway: Option<String>,
    /// When the sign-in runs out that they came with, in Unix seconds, and
    /// opens nothing more; `None` where no end of it is known.
    pub signed_in_until: Option<f64>,
}

impl Principal {
    /// A principal with roles and nothing else.
    pub fn new(subject_id: impl Into<String>, roles: impl IntoIterator<Item = Role>) -> Self {
        Self {
            subject_id: subject_id.into(),
            tenant_id: None,
            roles: roles.into_iter().collect(),
            scopes: BTreeSet::new(),
            claims: Map::new(),
            display_name: None,
            admin_session_scope: None,
            tunnel_share: false,
            link: None,
            gateway: None,
            signed_in_until: None,
        }
    }

    /// Whoever signed in as `own`, if anybody, and holds `link`. One who did
    /// not sign in goes by the link's name.
    #[must_use]
    pub fn with_link(own: Option<Self>, link: Self) -> Self {
        let mut principal = own.unwrap_or_else(|| Self::new(link.subject_id.clone(), []));
        principal.link = Some(Arc::new(link));
        principal
    }

    /// Whether the caller holds a tunnel link and did not sign in.
    #[must_use]
    pub fn is_only_a_link(&self) -> bool {
        let link = self.link.as_ref();
        link.is_some_and(|link| link.subject_id == self.subject_id)
    }

    /// Who this is among the people of every tenant; see [`identity_in`].
    #[must_use]
    pub fn person(&self) -> String {
        identity_in(self.tenant_id.as_deref(), &self.subject_id)
    }

    /// Who a resume token is good for: whoever the issuer calls by that name in
    /// that tenant or, of somebody who did not sign in, the link with that token.
    #[must_use]
    pub fn holder(&self, link_token: Option<&str>) -> String {
        let holder = if self.is_only_a_link() {
            json!(["link", hash_token(link_token.unwrap_or_default())])
        } else {
            json!([self.claims.get("iss"), self.tenant_id, self.subject_id])
        };
        dumps(&holder, &DumpsOptions::PYTHON_DEFAULT)
    }

    /// Whether this is a sign-in of the same person that ends later than `other`.
    /// The person is whoever the same issuer calls by that name in that tenant.
    ///
    /// One whose end is not known is not compared: it is of another kind.
    #[must_use]
    pub fn outlasts(&self, other: &Self) -> bool {
        let issuer = |of: &Self| of.claims.get("iss").filter(|iss| !iss.is_null()).cloned();
        let is_same = issuer(self) == issuer(other)
            && self.tenant_id == other.tenant_id
            && self.subject_id == other.subject_id;
        let ends = self.signed_in_until.zip(other.signed_in_until);
        is_same && ends.is_some_and(|(ends, before)| ends > before)
    }

    /// Whether this is a grant for that one session: a share or control link, or
    /// an admin of it alone.
    #[must_use]
    pub fn names_session(&self, session_id: &str) -> bool {
        self.admin_session_scope.as_deref() == Some(session_id)
            || is_share_grant(&self.subject_id, session_id)
    }

    /// The name to show: the display name, or the subject.
    #[must_use]
    pub fn name(&self) -> &str {
        match self.display_name.as_deref() {
            Some(name) if !name.is_empty() => name,
            _ => &self.subject_id,
        }
    }
}

/// A caller as the hub knows them.
impl From<&Principal> for crate::hub::Principal {
    fn from(principal: &Principal) -> Self {
        let roles = principal.roles.iter();
        Self {
            subject_id: principal.subject_id.clone(),
            tenant_id: principal.tenant_id.clone(),
            roles: roles.map(|role| role.as_str().to_owned()).collect(),
            claims: principal.claims.clone(),
        }
    }
}

/// Claims are personal data, so only their names are shown.
impl fmt::Debug for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Principal")
            .field("subject_id", &self.subject_id)
            .field("tenant_id", &self.tenant_id)
            .field("roles", &self.roles)
            .field("scopes", &self.scopes)
            .field("claims", &self.claims.keys().collect::<Vec<_>>())
            .field("display_name", &self.display_name)
            .field("admin_session_scope", &self.admin_session_scope)
            .field("tunnel_share", &self.tunnel_share)
            .field("link", &self.link)
            .field("gateway", &self.gateway)
            .field("signed_in_until", &self.signed_in_until)
            .finish()
    }
}

/// Nobody in particular: a viewer.
#[must_use]
pub fn anonymous() -> Principal {
    Principal::new(ANONYMOUS, [Role::Viewer])
}

/// One entry for the audit trail. Never holds a credential.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEvent {
    /// `auth.success`, `auth.failure` or `auth.webhook_idp_failure`.
    pub action: &'static str,
    /// Who it is about, when known.
    pub principal: Option<String>,
    /// The tenant within which that is a name.
    pub tenant_id: Option<String>,
    /// The particulars.
    pub detail: Map<String, Value>,
}

/// Receives audit events. The server points it at its audit log; it is called
/// inline, so it must not block.
pub type AuditHook = Arc<dyn Fn(AuditEvent) + Send + Sync>;

/// Why a request could not be authenticated at all, as opposed to being
/// anonymous.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// The configured mode does not exist.
    #[error("unknown auth mode: {0}")]
    UnknownMode(String),
}

/// Turns the credentials of a request into a principal.
#[async_trait]
pub trait IdentityProvider: Send + Sync {
    /// The principal, or `None` when the request is to be denied.
    async fn authenticate(&self, request: &AuthRequest) -> Result<Option<Principal>, AuthError>;
}
