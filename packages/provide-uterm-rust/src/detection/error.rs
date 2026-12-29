// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Module errors.

use std::path::PathBuf;

/// Errors of rule loading, flow advancement and screen saving. Messages match
/// the Python reference's prefixes.
#[derive(Debug, thiserror::Error)]
pub enum DetectionError {
    /// A rules file path does not exist.
    #[error("Rules file not found: {}", .0.display())]
    RulesNotFound(PathBuf),
    /// A rules file could not be read or validated.
    #[error("Failed to load rules from {}: {reason}", .path.display())]
    Load {
        /// The file.
        path: PathBuf,
        /// Why it failed.
        reason: String,
    },
    /// Inline JSON rules could not be validated.
    #[error("Failed to parse rules: {0}")]
    Parse(#[from] serde_json::Error),
    /// Inline or file rules exceed a documented limit.
    #[error("Failed to parse rules: {0}")]
    RulesLimit(String),
    /// A parameter is out of range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    /// A screen exceeds [`MAX_SCREEN_BYTES`](super::MAX_SCREEN_BYTES).
    #[error("screen of {0} bytes exceeds the limit")]
    ScreenTooLarge(usize),
    /// No flow of that id exists.
    #[error("unknown flow: {0}")]
    UnknownFlow(String),
    /// Every `-dupN` file name is taken.
    #[error("Could not find free filename after 10,000 attempts for {0}")]
    NoFreeFilename(String),
    /// Writing a screen failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
