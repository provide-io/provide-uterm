// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who is calling, and what they are told when they may not.
//!
//! Port of `provide.uterm.ai.auth`. Every tool call passes
//! [`Authorization::check`] before anything is sent to the server.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use super::policy::{role_at_least, Role};

/// Who is calling a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPrincipal {
    subject_id: String,
    roles: BTreeSet<String>,
}

impl Default for McpPrincipal {
    /// An anonymous viewer.
    fn default() -> Self {
        Self::new("", [Role::Viewer.as_str()])
    }
}

impl McpPrincipal {
    /// A principal with these roles. An empty subject is `anonymous`; a role
    /// name that is not a [`Role`] grants nothing.
    pub fn new<R: Into<String>>(
        subject_id: impl Into<String>,
        roles: impl IntoIterator<Item = R>,
    ) -> Self {
        let subject_id = subject_id.into();
        Self {
            subject_id: if subject_id.is_empty() {
                "anonymous".to_owned()
            } else {
                subject_id
            },
            roles: roles.into_iter().map(Into::into).collect(),
        }
    }

    /// The principal named by `X-Uterm-Principal` and `X-Uterm-Role`, or
    /// `None` when neither is there. Names are case-insensitive and the last
    /// of a repeated header counts.
    ///
    /// These are the headers the operator configured this process with, never
    /// something a caller sent.
    #[must_use]
    pub fn from_headers(headers: &[(String, String)]) -> Option<Self> {
        let find = |wanted: &str| {
            headers
                .iter()
                .rev()
                .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
                .map(|(_, value)| value.as_str())
        };
        let (subject, role) = (find("x-uterm-principal"), find("x-uterm-role"));
        if subject.is_none() && role.is_none() {
            return None;
        }
        let role = role.filter(|role| !role.is_empty());
        Some(Self::new(
            subject.unwrap_or_default(),
            [role.unwrap_or(Role::Viewer.as_str())],
        ))
    }

    /// Who this is.
    #[must_use]
    pub fn subject_id(&self) -> &str {
        &self.subject_id
    }

    /// The role names held, sorted.
    pub fn roles(&self) -> impl Iterator<Item = &str> {
        self.roles.iter().map(String::as_str)
    }

    /// The most privileged role name held, `viewer` when there is none.
    #[must_use]
    pub fn primary_role(&self) -> &str {
        self.roles()
            .max_by_key(|role| role.parse::<Role>().ok())
            .unwrap_or(Role::Viewer.as_str())
    }

    /// Reports whether any role held is at least `minimum`.
    #[must_use]
    pub fn has_at_least(&self, minimum: Role) -> bool {
        self.roles().any(|role| role_at_least(role, minimum))
    }
}

/// The authorization every tool call goes through.
#[derive(Debug, Clone, Default)]
pub struct Authorization {
    /// The caller when the transport authenticates nobody, as stdio does.
    pub default_principal: McpPrincipal,
}

impl Authorization {
    /// The caller: `identity` when the transport authenticated one, with the
    /// default principal's roles, since an identity is not an authorization.
    #[must_use]
    pub fn resolve(&self, identity: Option<&str>) -> McpPrincipal {
        match identity {
            Some(subject) => McpPrincipal {
                subject_id: subject.to_owned(),
                roles: self.default_principal.roles.clone(),
            },
            None => self.default_principal.clone(),
        }
    }

    /// Lets the caller through.
    ///
    /// # Errors
    ///
    /// The result to answer with when the caller holds less than `minimum`.
    pub fn check(
        &self,
        tool: &str,
        minimum: Role,
        identity: Option<&str>,
    ) -> Result<(), Map<String, Value>> {
        let principal = self.resolve(identity);
        if principal.has_at_least(minimum) {
            return Ok(());
        }
        Err(Map::from_iter([
            ("success".to_owned(), json!(false)),
            ("error".to_owned(), json!("authorization_denied")),
            ("tool".to_owned(), json!(tool)),
            ("required_role".to_owned(), json!(minimum.as_str())),
            ("principal".to_owned(), json!(principal.subject_id)),
            ("principal_roles".to_owned(), json!(principal.roles)),
        ]))
    }
}
