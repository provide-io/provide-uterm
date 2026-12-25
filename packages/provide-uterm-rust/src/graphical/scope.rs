// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tenant-isolation capability.

/// Which targets a caller may touch: one tenant's, or — for the system scope —
/// all of them. Derived from the authenticated principal, never from client
/// input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub(super) tenant_id: Option<String>,
    pub(super) is_system: bool,
}

impl Scope {
    /// A single tenant's scope, or `None` for a blank tenant.
    #[must_use]
    pub fn for_tenant(tenant_id: &str) -> Option<Self> {
        (!tenant_id.trim().is_empty()).then(|| Self {
            tenant_id: Some(tenant_id.to_owned()),
            is_system: false,
        })
    }

    /// The scope of the system itself, which covers every target.
    #[must_use]
    pub const fn system() -> Self {
        Self {
            tenant_id: None,
            is_system: true,
        }
    }

    /// The tenant, unless this is the system scope.
    #[must_use]
    pub fn tenant_id(&self) -> Option<&str> {
        self.tenant_id.as_deref()
    }

    /// Whether this is the system scope.
    #[must_use]
    pub const fn is_system(&self) -> bool {
        self.is_system
    }

    /// Whether the scope is exactly one of system and tenant. The public
    /// constructors make no other kind; registries check all the same.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.is_system != self.tenant_id.is_some()
    }

    /// Whether the scope covers a target owned by `tenant_id` (blank for a
    /// target no tenant owns).
    #[must_use]
    pub fn permits(&self, tenant_id: &str) -> bool {
        self.is_valid() && (self.is_system || self.tenant_id.as_deref() == Some(tenant_id))
    }
}
