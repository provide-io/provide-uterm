// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Module errors.

use super::pyformat::PyFormatError;

/// Errors of scanning and of configuring a streaming detector.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AnnotationError {
    /// A malformed description template (Python's uncaught `ValueError`).
    #[error(transparent)]
    Template(#[from] PyFormatError),
    /// Event text longer than [`MAX_TEXT_BYTES`](super::MAX_TEXT_BYTES).
    #[error("event text of {0} bytes exceeds the limit")]
    TextTooLarge(usize),
    /// A carry bound above [`MAX_CARRY`](super::MAX_CARRY).
    #[error("max_carry {0} exceeds the limit")]
    CarryTooLarge(usize),
}
