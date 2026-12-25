// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The three roles, and the filter every external role claim passes through.

use std::collections::BTreeSet;
use std::fmt;

use serde_json::Value;

use crate::pycompat::{str_value, strip};

/// What a principal is trusted with. Ordered: a later role can do everything
/// an earlier one can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Watches sessions. The fallback for anything unrecognised.
    Viewer,
    /// Runs sessions.
    Operator,
    /// Runs the server.
    Admin,
}

impl Role {
    /// Every role, least privileged first.
    pub const ALL: [Self; 3] = [Self::Viewer, Self::Operator, Self::Admin];

    /// The role's name in claims, headers and API responses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    /// The role `name` is, ignoring case and surrounding space.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let name = strip(name).to_lowercase();
        Self::ALL.into_iter().find(|role| role.as_str() == name)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A roles claim that is not a list of any kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("roles must be a list")]
pub struct RoleError;

/// The known roles among `roles`, or `viewer` when there are none.
pub fn filter_known_roles<S: AsRef<str>>(roles: impl IntoIterator<Item = S>) -> BTreeSet<Role> {
    let known: BTreeSet<Role> = roles
        .into_iter()
        .filter_map(|role| Role::parse(role.as_ref()))
        .collect();
    if known.is_empty() {
        BTreeSet::from([Role::Viewer])
    } else {
        known
    }
}

/// [`filter_known_roles`] over a JSON value. As in the reference, a string is
/// read as its characters and an object as its keys, so neither names a role
/// by accident.
///
/// # Errors
///
/// The value is a number, a boolean or null.
pub fn roles_from_value(value: &Value) -> Result<BTreeSet<Role>, RoleError> {
    match value {
        Value::Array(items) => Ok(filter_known_roles(items.iter().map(str_value))),
        Value::Object(map) => Ok(filter_known_roles(map.keys())),
        // No role is one character long.
        Value::String(_) => Ok(filter_known_roles::<&str>([])),
        _ => Err(RoleError),
    }
}
