// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who somebody is among the people of every tenant.

use crate::pycompat::strip;

/// The longest tenant id, in bytes.
const MAX_TENANT_BYTES: usize = 128;

/// The trimmed tenant id, or `None` when it is blank or not a tenant id: an
/// ASCII letter or digit, then up to 127 letters, digits, `_`, `.` and `-`.
#[must_use]
pub fn canonical_tenant_id(tenant_id: &str) -> Option<&str> {
    let text = strip(tenant_id);
    let valid = text.len() <= MAX_TENANT_BYTES
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    valid.then_some(text)
}

/// The person of that name in that tenant.
///
/// A name means somebody within a tenant alone. No tenant has a slash in it, so
/// the first one ends the tenant, which is empty for whoever has none.
#[must_use]
pub fn identity_in(tenant_id: Option<&str>, subject_id: &str) -> String {
    format!("{}/{subject_id}", tenant_id.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_somebody_within_a_tenant() {
        assert_eq!(identity_in(Some("acme"), "alice"), "acme/alice");
        assert_eq!(identity_in(None, "alice"), "/alice");
        // A name with a slash in it is nobody of another tenant.
        assert_ne!(
            identity_in(None, "acme/alice"),
            identity_in(Some("acme"), "alice")
        );
    }

    #[test]
    fn which_ids_a_tenant_may_have() {
        let longest = "a".repeat(128);
        for (given, tenant) in [
            ("acme", Some("acme")),
            (" 0.a_b-C\n", Some("0.a_b-C")),
            (longest.as_str(), Some(longest.as_str())),
            (&"a".repeat(129), None),
            ("", None),
            ("  ", None),
            ("_a", None),
            ("a/b", None),
            ("\u{e9}", None),
        ] {
            assert_eq!(canonical_tenant_id(given), tenant, "{given:?}");
        }
    }
}
