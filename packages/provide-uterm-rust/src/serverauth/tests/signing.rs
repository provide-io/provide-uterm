// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Webhook signatures and the replay cache.

use proptest::prelude::*;

use super::super::signing::{ReplayCache, REPLAY_CACHE_MAX_ENTRIES};
use super::super::{build_webhook_signature, verify_webhook_signature};
use super::{KEY, NOW};

#[test]
fn a_timestamp_must_be_a_finite_number() {
    // In the reference `nan` passes: no comparison with it is true.
    for timestamp in ["nan", "NaN", "inf", "-inf", "infinity", "1e999", "", "0x5"] {
        let signature = build_webhook_signature(KEY, b"body", timestamp);
        let fresh = verify_webhook_signature(KEY, b"body", Some(&signature), Some(timestamp), NOW);
        assert!(!fresh, "{timestamp}");
    }
    let signature = build_webhook_signature(KEY, b"body", "1.7e9");
    assert!(verify_webhook_signature(
        KEY,
        b"body",
        Some(&signature),
        Some("1.7e9"),
        NOW
    ));
}

#[test]
fn a_replay_is_seen_until_it_is_stale() {
    let mut cache = ReplayCache::new(300.0, REPLAY_CACHE_MAX_ENTRIES);
    assert!(!cache.seen_or_record("a", 0.0));
    assert!(cache.seen_or_record("a", 300.0));
    assert!(!cache.seen_or_record("b", 200.0));
    assert!(!cache.seen_or_record("a", 301.0));
    assert!(cache.seen_or_record("b", 301.0));
    assert_eq!(cache.len(), 2);
    assert!(!cache.seen_or_record("c", 1000.0));
    assert_eq!(cache.len(), 1);
}

#[test]
fn the_replay_cache_is_bounded() {
    let mut cache = ReplayCache::new(300.0, 3);
    for signature in ["a", "b", "c", "d"] {
        assert!(!cache.seen_or_record(signature, 1.0));
    }
    assert_eq!(cache.len(), 3);
    assert!(cache.seen_or_record("b", 1.0));
    assert!(!cache.seen_or_record("a", 1.0), "the oldest made room");
}

proptest! {
    #[test]
    fn a_signature_verifies_only_what_it_signs(
        body in prop::collection::vec(any::<u8>(), 0..64),
        other in prop::collection::vec(any::<u8>(), 0..64),
        offset in -400_i32..400,
    ) {
        let at = (NOW + f64::from(offset)).to_string();
        let signature = build_webhook_signature(KEY, &body, &at);
        let verify = |body: &[u8]| verify_webhook_signature(KEY, body, Some(&signature), Some(&at), NOW);
        prop_assert_eq!(verify(&body), offset.abs() <= 300);
        prop_assert!(body == other || !verify(&other));
    }

    #[test]
    fn untrusted_signature_headers(signature in "\\PC{0,80}", timestamp in "\\PC{0,20}") {
        prop_assert!(!verify_webhook_signature(KEY, b"", Some(&signature), Some(&timestamp), NOW));
    }
}
