// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control-message builders and the link-pattern registry.
//!
//! Ports `provide.uterm.control_channel_builders` and
//! `provide.uterm.control_channel_patterns`. Builders return payloads ready
//! for [`encode_control_frame`](crate::controlchannel::encode_control_frame);
//! an optional field that was not provided is absent, never null.

mod builders;
mod patterns;

#[cfg(test)]
mod tests;

use serde_json::Value;
use thiserror::Error;

use crate::pycompat::{dumps, DumpsOptions};

pub(crate) use builders::SignedIdentity;
pub use builders::{
    make_identity, make_link_patterns, make_presence_update, make_resume, make_resume_failed,
    make_resume_ok, make_session_token, IdentityOptions,
};
pub use patterns::{LinkPattern, LinkPatternRegistry};

/// A JSON object: the shape of every control message.
pub type Payload = serde_json::Map<String, Value>;

/// A control message that could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CtrlMsgError {
    /// A required string argument was empty.
    #[error("{builder}: '{field}' must be a non-empty string")]
    Empty {
        /// Builder that refused the argument.
        builder: &'static str,
        /// Argument that was empty.
        field: &'static str,
    },
    /// A link-pattern entry failed validation.
    #[error("make_link_patterns: entry[{index}] is invalid: {reason}")]
    InvalidEntry {
        /// Position of the entry.
        index: usize,
        /// What was wrong with it.
        reason: String,
    },
    /// The identity could not be signed.
    #[error("make_identity: cannot sign: {0}")]
    Signing(String),
    /// A [`LinkPattern`] was given an unknown action.
    #[error("invalid action {action}; must be one of ['cmd', 'focus', 'key', 'url']", action = crate::pycompat::str_repr(.0))]
    InvalidAction(String),
}

/// Actions a link pattern may take, sorted.
const VALID_LINK_ACTIONS: [&str; 4] = ["cmd", "focus", "key", "url"];

/// Serialises `value` as `json.dumps(value, sort_keys=True,
/// separators=(",", ":"))` — the bytes identity signatures cover.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    dumps(value, &DumpsOptions::CANONICAL)
}
