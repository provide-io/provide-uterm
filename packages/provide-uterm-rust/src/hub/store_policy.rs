// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser roles and policy contexts (Go `hub/store_policy.go`).

use std::collections::BTreeSet;
use std::str::FromStr as _;

use serde_json::{json, Map, Value};

use super::errors::{HubError, PolicyGateError, RoleResolveError};
use super::ext::{PolicyContext, Principal, PrincipalRef, Role};
use super::reservation::Deadline;
use super::socket::BrowserConn;
use super::termhub::TermHub;

const ANONYMOUS: &str = "anonymous";

/// Python truthiness of a claim.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// The highest role among names; anything unknown is a viewer.
fn highest(roles: &BTreeSet<String>) -> Role {
    if roles.contains(Role::Admin.as_str()) {
        Role::Admin
    } else if roles.contains(Role::Operator.as_str()) {
        Role::Operator
    } else {
        Role::Viewer
    }
}

fn role_from_claims(claims: &Map<String, Value>) -> Role {
    if is_truthy(claims.get("admin")) || is_truthy(claims.get("is_admin")) {
        Role::Admin
    } else if is_truthy(claims.get("operator")) {
        Role::Operator
    } else {
        Role::Viewer
    }
}

impl PrincipalRef {
    /// The subject, or `None` when it is empty.
    #[must_use]
    pub fn subject(&self) -> Option<&str> {
        let subject = match self {
            Self::Principal(Principal { subject_id, .. }) => subject_id,
            Self::Name(name) => name,
        };
        Some(subject.as_str()).filter(|s| !s.is_empty())
    }
}

impl TermHub {
    /// Asks the resolver for a browser's role. Without a resolver, and for
    /// anything it does not name, the browser is a viewer.
    ///
    /// # Errors
    /// [`HubError::Rejected`] as the resolver decided, otherwise
    /// [`HubError::BrowserRoleResolution`] when it failed or took over five
    /// seconds. The connection must then be refused.
    pub async fn resolve_role_for_browser(
        &self,
        ws: &BrowserConn,
        worker_id: &str,
    ) -> Result<Role, HubError> {
        let Some(resolver) = &self.config().resolve_browser_role else {
            return Ok(Role::Viewer);
        };
        let failed = || HubError::BrowserRoleResolution(worker_id.to_owned());
        let Ok(answer) = Deadline::operation()
            .run(resolver.resolve_role(ws, worker_id))
            .await
        else {
            Self::log().warn(&format!(
                "resolve_browser_role_timeout worker_id={worker_id}"
            ));
            self.metric("browser_role_resolution_timeout", 1);
            return Err(failed());
        };
        match answer {
            Ok(None) => Ok(Role::Viewer),
            Ok(Some(name)) => Ok(Role::from_str(&name).unwrap_or_else(|error| {
                Self::log().warn(&format!(
                    "resolve_browser_role_invalid worker_id={worker_id} error={error}"
                ));
                Role::Viewer
            })),
            Err(RoleResolveError::Rejected(rejection)) => Err(rejection.into()),
            Err(RoleResolveError::Failed(error)) => {
                Self::log().warn(&format!(
                    "resolve_browser_role_failed worker_id={worker_id} error={error}"
                ));
                Err(failed())
            }
        }
    }

    /// The tenant of the session at `worker_id`, for a gate and the audit log.
    pub async fn session_tenant(&self, worker_id: &str) -> Option<String> {
        let resolver = self.config().resolve_browser_role.as_ref()?;
        resolver.session_tenant(worker_id).await
    }

    /// Describes `ws` to a gate. A full principal's roles override the role
    /// the browser connected with. Only the subject and role names are passed
    /// on, never claims.
    ///
    /// # Errors
    /// When the identity provider fails.
    pub async fn prepare_policy_context(
        &self,
        ws: &BrowserConn,
        worker_id: &str,
        action: Option<&str>,
    ) -> Result<PolicyContext, PolicyGateError> {
        let mut role = {
            let state = self.registry.lock();
            state
                .workers
                .get(worker_id)
                .and_then(|st| st.browsers.get(ws).copied())
        };
        let principal = match &self.config().identity_provider {
            Some(provider) => provider.resolve_principal(ws).await?,
            None => ws.socket().principal(),
        };
        let mut client_id = ANONYMOUS.to_owned();
        let mut tenant_id = None;
        let mut metadata = Map::new();
        match principal {
            Some(PrincipalRef::Principal(principal)) => {
                role = Some(if self.config().delegate_roles {
                    highest(&principal.roles)
                } else {
                    role_from_claims(&principal.claims)
                });
                metadata.insert(
                    "principal".to_owned(),
                    json!({"subject_id": principal.subject_id, "roles": principal.roles}),
                );
                client_id = principal.subject_id;
                tenant_id = principal.tenant_id;
            }
            Some(PrincipalRef::Name(name)) if !name.is_empty() => {
                metadata.insert("principal".to_owned(), Value::String(name.clone()));
                client_id = name;
            }
            _ => {}
        }
        Ok(PolicyContext {
            worker_id: worker_id.to_owned(),
            client_id,
            tenant_id,
            session_tenant_id: self.session_tenant(worker_id).await,
            role,
            action: action.map(str::to_owned),
            metadata,
        })
    }
}
