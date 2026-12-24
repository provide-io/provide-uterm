// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `annotation` — port of the Go package of the same name (Python
//! `provide.uterm.annotation`): data models, built-in detection rules, the
//! hot-path [`PatternDetector`] and the stateful [`StreamingDetector`].
//!
//! Patterns compile with the `regex` crate, which, like Go's RE2, rejects
//! look-around and back-references: [`compile_pattern`] surfaces a
//! [`Re2TranslateError`] for them. `\w`, `\b` and `\d` are Unicode-aware as
//! in Python (Go's are ASCII).

mod detector;
mod error;
mod masking;
mod models;
mod pyformat;
mod regex;
mod rules;
mod streaming;

pub use self::detector::{PatternDetector, MAX_TEXT_BYTES};
pub use self::error::AnnotationError;
pub use self::masking::{mask_secrets, SECRET_MARKER, SECRET_MASK_PATTERNS};
pub use self::models::{
    annotation_match_key, event_types, Annotation, AnnotationSpan, DetectionRule, EventTypeSet,
};
pub use self::pyformat::{PyFormatError, PyFormatErrorKind};
pub use self::regex::{compile_pattern, Re2TranslateError, RegexFault, MAX_PATTERN_BYTES};
pub use self::rules::BUILTIN_RULES;
pub use self::streaming::{StreamingDetector, MAX_CARRY};

#[cfg(test)]
mod tests_detector;
#[cfg(test)]
mod tests_models;
#[cfg(test)]
mod tests_properties;
