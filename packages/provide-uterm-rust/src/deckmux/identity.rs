// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Identity-frame parsing and the principal adapter (Python `_identity.py`).

use std::collections::HashSet;
use std::fmt;
use std::hash::BuildHasher;

use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

use super::names::{generate_color, generate_initials, generate_name};
use super::presence::UserPresence;
use super::service::Principal;
use super::MAX_JSON_DEPTH;
use crate::ctrlmsg::SignedIdentity;
use crate::people::identity_in;
use crate::pycompat::{dumps_map_bounded, is_py_space, DumpsLimits, DumpsOptions};

/// Largest canonical claims encoding accepted: the reference's 1 MiB control
/// payload limit, times the worst-case growth of `ensure_ascii` escaping.
pub const MAX_CLAIMS_BYTES: usize = 6 * 1_048_576;

const CLAIMS_LIMITS: DumpsLimits = DumpsLimits {
    max_depth: MAX_JSON_DEPTH,
    max_bytes: MAX_CLAIMS_BYTES,
};

/// An identity subject with free-form claims and an SSH fingerprint.
#[derive(Clone, Default, PartialEq)]
pub struct ResolvedIdentity {
    /// Opaque, consumer-defined subject.
    pub subject: String,
    /// Free-form claims.
    pub claims: Map<String, Value>,
    /// SSH key fingerprint, or empty.
    pub fingerprint: String,
}

/// Claims are consumer-defined and may carry credentials, so only their
/// names are printed.
impl fmt::Debug for ResolvedIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedIdentity")
            .field("subject", &self.subject)
            .field("claim_names", &self.claims.keys().collect::<Vec<_>>())
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

/// Whether `version` equals 1 to Python, as `1`, `1.0` and `true` all do.
fn supported_version(version: &Value) -> bool {
    match version {
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// Extract a [`ResolvedIdentity`] from a control-channel frame.
///
/// Returns `None` when the frame is not an `identity` message, the version is
/// not understood, the subject is not a non-empty string, or a non-empty
/// `expected_secret` is given and the HMAC signature does not verify.
/// Malformed claims become an empty object; claims nested past the
/// reference's frame depth, or over [`MAX_CLAIMS_BYTES`], reject the frame.
///
/// The signature is the lowercase hex HMAC-SHA256 of the canonical JSON array
/// `[version,subject,fingerprint,transport,claims]`. A field that is absent or
/// of the wrong type counts as empty before signing.
#[must_use]
pub fn parse_identity_frame(
    frame: &Map<String, Value>,
    expected_secret: Option<&[u8]>,
) -> Option<ResolvedIdentity> {
    let text = |key: &str| frame.get(key).and_then(Value::as_str);
    if text("type") != Some("identity") {
        return None;
    }
    let version = frame.get("version").filter(|v| supported_version(v))?;
    let subject = text("subject").filter(|s| !s.is_empty())?;
    let claims = frame
        .get("claims")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // Bounds the claims whether or not a signature is checked.
    let claims_json = dumps_map_bounded(&claims, &DumpsOptions::CANONICAL, CLAIMS_LIMITS)?;
    let fingerprint = text("fingerprint").unwrap_or_default();

    if let Some(secret) = expected_secret.filter(|s| !s.is_empty()) {
        let signature = text("signature").filter(|s| !s.is_empty())?;
        let fields = SignedIdentity {
            version,
            subject,
            fingerprint,
            transport: text("transport").unwrap_or_default(),
            claims_json: &claims_json,
        };
        let expected = fields.signature(secret).ok()?;
        // The hex text is compared, as in Python: upper-case digits, or
        // anything but ASCII, never verify.
        if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
            return None;
        }
    }

    Some(ResolvedIdentity {
        subject: subject.to_owned(),
        claims,
        fingerprint: fingerprint.to_owned(),
    })
}

/// A claim as a non-empty stripped string.
fn claim<'a>(claims: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let stripped = claims.get(key)?.as_str()?.trim_matches(is_py_space);
    (!stripped.is_empty()).then_some(stripped)
}

/// `sre:alice` gives `alice`; a subject without a colon is used whole.
pub(super) fn name_from_subject(subject: &str) -> Option<&str> {
    let tail = subject.split_once(':').map_or(subject, |(_, tail)| tail);
    let stripped = tail.trim_matches(is_py_space);
    (!stripped.is_empty()).then_some(stripped)
}

fn claimed_name(identity: &ResolvedIdentity) -> Option<&str> {
    claim(&identity.claims, "display_name")
        .or_else(|| claim(&identity.claims, "display"))
        .or_else(|| name_from_subject(&identity.subject))
}

/// Build a [`UserPresence`] from an identity. The user id is always the
/// subject; missing name, color and role fall back to values derived from
/// `connection_id` and the caller's `role`.
#[must_use]
pub fn presence_from_identity<S: BuildHasher>(
    identity: &ResolvedIdentity,
    connection_id: &str,
    taken_colors: &HashSet<String, S>,
    role: &str,
) -> UserPresence {
    let name = claimed_name(identity).map_or_else(|| generate_name(connection_id), str::to_owned);
    let color = claim(&identity.claims, "color").map_or_else(
        || generate_color(connection_id, taken_colors),
        str::to_owned,
    );
    let role = claim(&identity.claims, "role").unwrap_or(role);
    let mut presence = UserPresence::new(&identity.subject, &name, &color, role);
    presence.initials = generate_initials(&name);
    presence
}

/// A [`ResolvedIdentity`] viewed as a [`Principal`].
#[derive(Clone, Debug, PartialEq)]
pub struct IdentityPrincipal {
    display_name: String,
    identity: ResolvedIdentity,
}

impl IdentityPrincipal {
    /// The identity this principal was built from.
    #[must_use]
    pub fn identity(&self) -> &ResolvedIdentity {
        &self.identity
    }
}

impl Principal for IdentityPrincipal {
    fn person(&self) -> String {
        identity_in(None, self.subject_id())
    }

    fn subject_id(&self) -> &str {
        &self.identity.subject
    }

    fn display_name(&self) -> Option<&str> {
        Some(&self.display_name)
    }
}

/// Adapt an identity to the principal shape the service consumes.
#[must_use]
pub fn identity_as_principal(identity: ResolvedIdentity) -> IdentityPrincipal {
    let display_name = claimed_name(&identity)
        .unwrap_or(&identity.subject)
        .to_owned();
    IdentityPrincipal {
        display_name,
        identity,
    }
}
