// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Registry and validation errors.

/// What kind of failure a [`GraphicalError`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The target id is taken.
    AlreadyExists,
    /// No such target.
    NotFound,
    /// The target is seeded from configuration.
    Immutable,
    /// The scope does not cover the target.
    Forbidden,
    /// A concurrent change won, or the registry is full.
    Conflict,
    /// The definition is malformed.
    Invalid,
    /// The registry is closed.
    Closed,
    /// The storage backend failed.
    Backend,
}

/// A coded failure. The message is fixed text: it never carries a value from
/// the target, nor the backend's own error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct GraphicalError {
    /// What kind of failure this is.
    pub code: ErrorCode,
    /// The message the reference gives.
    pub message: &'static str,
}

impl GraphicalError {
    pub(super) const fn new(code: ErrorCode, message: &'static str) -> Self {
        Self { code, message }
    }

    pub(super) const fn invalid(message: &'static str) -> Self {
        Self::new(ErrorCode::Invalid, message)
    }

    pub(super) const fn forbidden() -> Self {
        Self::new(ErrorCode::Forbidden, "graphical target tenant scope denied")
    }

    pub(super) const fn not_found() -> Self {
        Self::new(ErrorCode::NotFound, "graphical target not found")
    }

    pub(super) const fn already_exists() -> Self {
        Self::new(ErrorCode::AlreadyExists, "graphical target already exists")
    }

    pub(super) const fn full() -> Self {
        Self::new(ErrorCode::Conflict, "graphical target limit reached")
    }
}
