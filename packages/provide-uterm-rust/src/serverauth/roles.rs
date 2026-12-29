// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The three roles, and the filter every external role claim passes through.

use std::collections::BTreeSet;
use std::fmt;

use crate::pycompat::strip;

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
