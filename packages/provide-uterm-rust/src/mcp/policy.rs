// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which role each tool needs, and which connectors a model may start.
//!
//! Port of `provide.uterm.ai.policy`. A tool's role is part of its entry in
//! the tool table, so a tool without a policy cannot be written down.

use std::fmt;
use std::str::FromStr;

use super::tools;
use super::McpError;

/// The role ladder, least privileged first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Read-only inspection.
    Viewer,
    /// Session lifecycle, input mode, annotation.
    Operator,
    /// Destructive or wide-reaching operations.
    Admin,
}

impl Role {
    /// The name used in headers, flags and results.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = McpError;

    /// Names are exact: `Admin` is not a role.
    fn from_str(name: &str) -> Result<Self, McpError> {
        [Self::Viewer, Self::Operator, Self::Admin]
            .into_iter()
            .find(|role| role.as_str() == name)
            .ok_or_else(|| McpError::UnknownRole(name.chars().take(64).collect()))
    }
}

/// Reports whether the role named `actual` is at least `minimum`. A name that
/// is no role ranks below every role.
#[must_use]
pub fn role_at_least(actual: &str, minimum: Role) -> bool {
    actual.parse::<Role>().is_ok_and(|role| role >= minimum)
}

/// The least role that may call `tool`; `None` when there is no such tool.
#[must_use]
pub fn required_role(tool: &str) -> Option<Role> {
    tools::find(tool).map(|spec| spec.role)
}

/// Connectors `session_create` may start.
pub const ALLOWED_CONNECTOR_TYPES: [&str; 6] = ["shell", "telnet", "ssh", "ws", "websocket", "pty"];

/// Reports whether `session_create` may start `connector_type`.
#[must_use]
pub fn is_allowed_connector(connector_type: &str) -> bool {
    ALLOWED_CONNECTOR_TYPES.contains(&connector_type)
}
