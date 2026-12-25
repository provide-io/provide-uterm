// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control-plane errors.

/// Control-plane result.
pub type Result<T> = std::result::Result<T, ControlPlaneError>;

/// A control-plane failure. No variant carries a record's field values.
#[derive(Debug, thiserror::Error)]
pub enum ControlPlaneError {
    /// Configuration is invalid or incomplete.
    #[error("{0}")]
    Configuration(String),
    /// The engine does not offer a requested capability.
    #[error("{0}")]
    Capability(String),
    /// A commit lost to a concurrently committed transaction; it may be
    /// retried.
    #[error("{0}")]
    Conflict(String),
    /// The database connection could not be initialised.
    #[error("failed to initialize sqlite control-plane connection: {0}")]
    Connection(String),
    /// The schema could not be migrated, or is newer than this build.
    #[error("failed to apply control-plane migration: {0}")]
    Migration(String),
    /// A record field or parameter is out of bounds.
    #[error("invalid {field}: {reason}")]
    Invalid {
        /// The offending field.
        field: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A table is at its row limit.
    #[error("control-plane {table} limit of {limit} rows reached")]
    Limit {
        /// The table.
        table: &'static str,
        /// Its limit.
        limit: u32,
    },
    /// Another transaction held the connection for too long.
    #[error("control-plane connection is busy")]
    Busy,
    /// The transaction was already committed or rolled back.
    #[error("control-plane transaction is closed")]
    Closed,
    /// The database rejected a statement or returned a malformed row.
    #[error("control-plane storage failure: {0}")]
    Storage(#[from] rusqlite::Error),
}

impl ControlPlaneError {
    /// Whether this is a retryable commit conflict.
    #[must_use]
    pub const fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict(_))
    }
}
