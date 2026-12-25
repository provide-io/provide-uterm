// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pure role/lease/session gates shared with the other ports.
//!
//! The contract is `spec/behavior.json`, with cases in
//! `spec/behavior_vectors.json`.

use thiserror::Error;

/// Message for a role below the operation's minimum.
pub const ERR_INSUFFICIENT_ROLE: &str = "forbidden: insufficient role";
/// Message for an operation that needs a lease the caller does not hold.
pub const ERR_NO_ACTIVE_LEASE: &str = "forbidden: no active lease";
/// Message for an operation that needs an active session.
pub const ERR_SESSION_INACTIVE: &str = "forbidden: session inactive";

/// Why an operation was refused. Messages match every other port.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PolicyError {
    /// The role ranks below the operation's minimum, or is unknown.
    #[error("{ERR_INSUFFICIENT_ROLE}")]
    InsufficientRole,
    /// The caller does not own the lease.
    #[error("{ERR_NO_ACTIVE_LEASE}")]
    NoActiveLease,
    /// The session is not active.
    #[error("{ERR_SESSION_INACTIVE}")]
    SessionInactive,
    /// The operation is not one the policy knows.
    #[error("forbidden: unknown operation {0}")]
    UnknownOperation(String),
}

/// Gates privileged input and control operations.
pub trait Engine {
    /// Whether a principal may inject input into a session.
    ///
    /// # Errors
    ///
    /// The reason injection is refused.
    fn can_inject(
        &self,
        session_id: &str,
        lease_id: &str,
        principal_id: &str,
        principal_role: &str,
    ) -> Result<(), PolicyError>;

    /// Whether `op` is allowed for `role` given the lease and session state.
    ///
    /// # Errors
    ///
    /// The reason the operation is refused.
    fn can_perform(
        &self,
        op: &str,
        role: &str,
        lease_owned: bool,
        session_active: bool,
    ) -> Result<(), PolicyError>;
}

/// The cross-language behavioural contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Strict;

/// Rank of `operator`, the minimum role for every known operation.
const OPERATOR_RANK: u8 = 1;

fn role_rank(role: &str) -> Option<u8> {
    match role {
        "viewer" => Some(0),
        "operator" => Some(OPERATOR_RANK),
        "admin" => Some(2),
        _ => None,
    }
}

impl Engine for Strict {
    /// The human-relay entry point: `input_inject` with an active session,
    /// where any non-empty lease id counts as owning the lease.
    fn can_inject(
        &self,
        _session_id: &str,
        lease_id: &str,
        _principal_id: &str,
        principal_role: &str,
    ) -> Result<(), PolicyError> {
        self.can_perform("input_inject", principal_role, !lease_id.is_empty(), true)
    }

    fn can_perform(
        &self,
        op: &str,
        role: &str,
        lease_owned: bool,
        session_active: bool,
    ) -> Result<(), PolicyError> {
        let (needs_lease, needs_session) = match op {
            "input_inject" => (true, false),
            "hijack_step" => (true, true),
            "hijack_acquire" => (false, true),
            "hijack_release" => (false, false),
            _ => return Err(PolicyError::UnknownOperation(op.to_owned())),
        };
        if role_rank(role).is_none_or(|rank| rank < OPERATOR_RANK) {
            return Err(PolicyError::InsufficientRole);
        }
        if needs_lease && !lease_owned {
            return Err(PolicyError::NoActiveLease);
        }
        if needs_session && !session_active {
            return Err(PolicyError::SessionInactive);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn can_inject() {
        let inject = |lease, role| Strict.can_inject("session123", lease, "bob", role);
        assert_eq!(
            inject("lease456", "viewer"),
            Err(PolicyError::InsufficientRole)
        );
        assert_eq!(
            inject("lease456", "nobody"),
            Err(PolicyError::InsufficientRole)
        );
        assert_eq!(inject("lease456", "operator"), Ok(()));
        assert_eq!(inject("", "operator"), Err(PolicyError::NoActiveLease));
        assert_eq!(inject("lease456", "admin"), Ok(()));
    }

    /// A viewer is a known role with no power; anything else is no role.
    #[test]
    fn roles_are_ranked() {
        let ranks = ["viewer", "operator", "admin", "root", ""].map(role_rank);
        assert_eq!(ranks, [Some(0), Some(1), Some(2), None, None]);
    }

    #[test]
    fn unknown_operation() {
        let err = Strict.can_perform("nope", "admin", true, true).unwrap_err();
        assert_eq!(err.to_string(), "forbidden: unknown operation nope");
    }

    #[test]
    fn session_inactive() {
        let err = Strict
            .can_perform("hijack_step", "operator", true, false)
            .unwrap_err();
        assert_eq!(err.to_string(), ERR_SESSION_INACTIVE);
    }

    proptest! {
        /// Total on any strings, and never more permissive for a lower role
        /// or for missing preconditions.
        #[test]
        fn permissions_are_monotone(
            op in "input_inject|hijack_(step|acquire|release)|.{0,12}",
            role in "viewer|operator|admin|.{0,8}",
            lease: bool,
            active: bool,
        ) {
            let allowed = |role: &str, lease, active| Strict.can_perform(&op, role, lease, active).is_ok();
            if allowed(&role, lease, active) {
                prop_assert!(matches!(role.as_str(), "operator" | "admin"));
                prop_assert!(allowed("admin", true, true));
                prop_assert!(allowed("operator", lease, active));
            }
            prop_assert!(!allowed("viewer", lease, active));
        }
    }
}
