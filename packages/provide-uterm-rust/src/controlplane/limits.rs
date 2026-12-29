// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounds every write is checked against.
//!
//! The other ports leave these fields unbounded; the values here are far above
//! anything they produce, so they refuse only runaway or hostile input.

use super::{ControlPlaneError, Result};

/// Longest identifier (session, approval, hijack, target, tenant), in bytes.
pub const MAX_ID_BYTES: usize = 1024;
/// Longest token value or secret, in bytes.
pub const MAX_SECRET_BYTES: usize = 16 * 1024;
/// Longest name, owner, role, endpoint or reference, in bytes.
pub const MAX_NAME_BYTES: usize = 4096;
/// Longest approval command or target `config` document, in bytes.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Most graphical targets one control plane holds.
pub const MAX_GRAPHICAL_TARGETS: u32 = 10_000;
/// Most approvals that may be pending at once.
pub const MAX_PENDING_APPROVALS: u32 = 10_000;

/// Rejects an empty or over-long identifier.
pub(super) fn id(field: &'static str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(ControlPlaneError::Invalid {
            field,
            reason: "must not be empty",
        });
    }
    text(field, value, MAX_ID_BYTES)
}

/// Rejects a value longer than `max` bytes.
pub(super) fn text(field: &'static str, value: &str, max: usize) -> Result<()> {
    if value.len() > max {
        return Err(ControlPlaneError::Invalid {
            field,
            reason: "is too long",
        });
    }
    Ok(())
}

/// [`text`] for an optional value.
pub(super) fn opt_text(field: &'static str, value: Option<&String>, max: usize) -> Result<()> {
    value.map_or(Ok(()), |value| text(field, value, max))
}

/// Rejects NaN and the infinities. `SQLite` stores NaN as NULL, and NaN is
/// unequal to itself, which would make every commit look like a conflict.
pub(super) fn time(field: &'static str, value: f64) -> Result<()> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(ControlPlaneError::Invalid {
            field,
            reason: "must be a finite number",
        })
    }
}

/// [`time`] for an optional value.
pub(super) fn opt_time(field: &'static str, value: Option<f64>) -> Result<()> {
    value.map_or(Ok(()), |value| time(field, value))
}

/// Rejects a row count that has reached `limit`.
pub(super) fn rows(table: &'static str, count: u64, limit: u32) -> Result<()> {
    if count >= u64::from(limit) {
        return Err(ControlPlaneError::Limit { table, limit });
    }
    Ok(())
}
