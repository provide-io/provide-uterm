// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Protocol negotiation and the hijack lease against the `CPython` corpora
//! recorded by `gen_contracts_golden.py`, `gen_workerhello_golden.py` and
//! `gen_bridge_golden.py`.

#![cfg(test)]

use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::bridge::{
    negotiate, negotiate_from_hello, negotiate_protocol_version, parse_client_range, Grant,
    HijackCoordinator, HijackSession, LeaseError, Refusal, CURRENT_PROTOCOL_VERSION,
    MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, PREFERRED_PROTOCOL_VERSION,
};
use serde_json::{json, Value};

fn golden(name: &str) -> Value {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{root}/{name}_golden.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn negotiation_matches_the_reference() {
    let corpus = golden("contracts");
    for (name, value) in [
        ("min_protocol_version", MIN_PROTOCOL_VERSION),
        ("max_protocol_version", MAX_PROTOCOL_VERSION),
        ("preferred_protocol_version", PREFERRED_PROTOCOL_VERSION),
        ("current_protocol_version", CURRENT_PROTOCOL_VERSION),
    ] {
        assert_eq!(corpus[name], value, "{name}");
    }
    let cases = corpus["negotiations"].as_array().unwrap();
    assert_eq!(cases.len(), 25);
    for case in cases {
        let (min, max) = (
            case["client_min"].as_i64().unwrap(),
            case["client_max"].as_i64().unwrap(),
        );
        assert_eq!(
            json!(negotiate_protocol_version(min, max)),
            case["selected"]
        );
    }
}

#[test]
fn hellos_match_the_reference() {
    let corpus = golden("workerhello");
    let cases = corpus["hellos"].as_array().unwrap();
    assert_eq!(cases.len(), 27);
    for case in cases {
        let hello = case["hello"].as_object().unwrap();
        let (min, max) = parse_client_range(hello);
        let got = json!([min, max, negotiate_from_hello(hello).ok()]);
        let want = json!([case["client_min"], case["client_max"], case["selected"]]);
        assert_eq!(got, want, "{}", case["name"]);
    }
}

#[test]
fn a_mismatch_names_both_ranges() {
    let error = negotiate(2, 5).unwrap_err();
    assert_eq!((error.client_min, error.client_max), (2, 5));
    assert_eq!(
        error.to_string(),
        "protocol_mismatch: client=[2,5] server=[1,1]"
    );
}

const NOW: Duration = Duration::from_secs(1000);

fn at(seconds: u64) -> Duration {
    NOW + Duration::from_secs(seconds)
}

/// The corpus's own description of a result.
fn describe(error: Option<LeaseError>, is_renewal: bool, session: Option<&HijackSession>) -> Value {
    json!({
        "ok": error.is_none(),
        "error": error.map(|e| e.to_string()),
        "is_renewal": is_renewal,
        "has_session": session.is_some(),
        "owner": session.map(|s| s.owner.as_str()),
        "expires_at": session.map(|s| s.lease_expires_at.as_secs_f64()),
    })
}

fn refused(refusal: &Refusal) -> Value {
    describe(Some(refusal.reason), false, refusal.session.as_deref())
}

fn acquired(result: &Result<Grant, Refusal>) -> Value {
    match result {
        Ok(grant) => describe(None, grant.is_renewal, Some(&grant.session)),
        Err(refusal) => refused(refusal),
    }
}

fn beaten(result: &Result<HijackSession, Refusal>) -> Value {
    match result {
        Ok(session) => describe(None, false, Some(session)),
        Err(refusal) => refused(refusal),
    }
}

fn released(result: &Result<(), Refusal>) -> Value {
    match result {
        Ok(()) => describe(None, false, None),
        Err(refusal) => refused(refusal),
    }
}

/// The transcript of `_coordinator_record`, step by step.
#[test]
fn the_lease_matches_the_reference() {
    let want = golden("bridge")["coordinator"].clone();
    let fresh = HijackCoordinator::new();
    let first = fresh.acquire_at("alice", 90, NOW);
    let renewal = fresh.acquire_at("alice", 90, at(10));
    assert_eq!(acquired(&first), want["first"]);
    assert_eq!(acquired(&renewal), want["renewal"]);
    assert_eq!(
        json!(first.unwrap().session.hijack_id != renewal.unwrap().session.hijack_id),
        want["renewal_mints_new_id"]
    );
    assert_eq!(
        acquired(&fresh.acquire_at("bob", 90, at(20))),
        want["contested"]
    );

    let lapsed = HijackCoordinator::new();
    lapsed.acquire_at("alice", 1, NOW).unwrap();
    assert_eq!(
        acquired(&lapsed.acquire_at("bob", 90, at(2))),
        want["after_expiry"]
    );

    let beats = HijackCoordinator::new();
    let id = beats
        .acquire_at("alice", 90, NOW)
        .unwrap()
        .session
        .hijack_id;
    for (id, owner, second, name) in [
        (id.as_str(), None, 5, "good_beat"),
        ("not-the-id", None, 6, "wrong_id"),
        (&id, Some("bob"), 7, "wrong_owner"),
        (&id, Some("alice"), 8, "right_owner"),
    ] {
        let result = beats.heartbeat_at(id, 120, owner, at(second));
        assert_eq!(beaten(&result), want[name], "{name}");
    }

    let idle = HijackCoordinator::new();
    assert_eq!(
        beaten(&idle.heartbeat_at("anything", 90, None, NOW)),
        want["beat_when_idle"]
    );
    assert_eq!(
        released(&idle.release("anything")),
        want["release_when_idle"]
    );

    let held = HijackCoordinator::new();
    let id = held.acquire_at("alice", 90, NOW).unwrap().session.hijack_id;
    for (id, name) in [
        ("not-the-id", "wrong_release"),
        (&id, "good_release"),
        (&id, "double_release"),
    ] {
        assert_eq!(released(&held.release(id)), want[name], "{name}");
    }

    let gate = HijackCoordinator::new();
    let id = gate.acquire_at("alice", 90, NOW).unwrap().session.hijack_id;
    for (coordinator, id, second, name) in [
        (&gate, id.as_str(), 1, "can_send_with_id"),
        (&gate, "nope", 1, "can_send_wrong_id"),
        (&gate, "", 1, "can_send_no_id"),
        (&idle, "anything", 1, "can_send_when_idle"),
        (&gate, &id, 1000, "can_send_after_expiry"),
    ] {
        let got = coordinator.can_send_input_at(id, at(second));
        assert_eq!(got, want[name], "{name}");
    }
    // Asking about a lapsed lease does not clear it: its holder can still
    // release it.
    assert_eq!(gate.session_at(at(1000)), None);
    assert_eq!(released(&gate.release(&id)), want["stale_release"]);
}

#[test]
fn leases_are_clamped_as_in_the_reference() {
    let corpus = golden("bridge");
    let cases = corpus["lease_clamps"].as_array().unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let requested = case["requested"].as_i64().unwrap();
        let grant = HijackCoordinator::new().acquire_at("alice", requested, NOW);
        let expiry = grant.unwrap().session.lease_expires_at;
        let lease = expiry.checked_sub(NOW).unwrap();
        assert_eq!(json!(lease.as_secs_f64()), case["granted_seconds"]);
    }
}

/// Go `TestCoordinatorExpiryAtExactBoundary`.
#[test]
fn a_lease_is_over_at_its_expiry() {
    let coordinator = HijackCoordinator::new();
    let id = coordinator
        .acquire_at("alice", 60, NOW)
        .unwrap()
        .session
        .hijack_id;
    let just_before = at(59) + Duration::from_millis(999);
    assert!(coordinator.session_at(just_before).is_some());
    assert!(coordinator.session_at(at(60)).is_none());
    let late = coordinator.heartbeat_at(&id, 60, None, at(60)).unwrap_err();
    assert_eq!(late.reason, LeaseError::NotHijacked);
    // That attempt, unlike a read, cleared the slot.
    assert_eq!(
        coordinator.release(&id).unwrap_err().reason,
        LeaseError::NotHijacked
    );
}

#[test]
fn the_process_clock_drives_the_plain_methods() {
    let coordinator = HijackCoordinator::new();
    let id = coordinator.acquire("alice", 90).unwrap().session.hijack_id;
    assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 4);
    assert!(coordinator.can_send_input(&id));
    assert_eq!(coordinator.heartbeat(&id, 90, None).unwrap().owner, "alice");
    let refusal = coordinator.acquire("bob", 90).unwrap_err();
    assert_eq!(refusal.to_string(), "already_hijacked");
    let shown = format!("{coordinator:?} {refusal:?} {:?}", coordinator.session());
    assert!(!shown.contains(&id), "{shown}");
    coordinator.release(&id).unwrap();
    assert!(coordinator.session().is_none());
}

proptest! {
    /// Whatever two owners do, at most one id is ever good, and it is the
    /// holder's.
    #[test]
    fn at_most_one_id_is_live(steps in prop::collection::vec((0u8..3, any::<bool>(), 0u64..5), 0..40)) {
        let coordinator = HijackCoordinator::new();
        let mut ids: Vec<(String, &str)> = Vec::new();
        let mut now = NOW;
        for (action, alice, passed) in steps {
            now += Duration::from_secs(passed);
            let owner = if alice { "alice" } else { "bob" };
            let latest = ids.iter().rev().find(|(_, o)| *o == owner).map(|(id, _)| id.clone());
            match (action, latest) {
                (0, _) => {
                    if let Ok(grant) = coordinator.acquire_at(owner, 4, now) {
                        ids.push((grant.session.hijack_id, owner));
                    }
                }
                (1, Some(id)) => { let _ = coordinator.heartbeat_at(&id, 4, Some(owner), now); }
                (_, Some(id)) => { let _ = coordinator.release(&id); }
                _ => {}
            }
            let good: Vec<_> = ids.iter().filter(|(id, _)| coordinator.can_send_input_at(id, now)).collect();
            match coordinator.session_at(now) {
                Some(session) => {
                    prop_assert_eq!(good.len(), 1);
                    prop_assert_eq!(good[0].1, session.owner);
                }
                None => prop_assert!(good.is_empty()),
            }
        }
    }

    #[test]
    fn a_selected_version_is_in_both_ranges(min in any::<i64>(), max in any::<i64>()) {
        if let Some(version) = negotiate_protocol_version(min, max) {
            prop_assert!((min..=max).contains(&version));
            prop_assert!((MIN_PROTOCOL_VERSION..=MAX_PROTOCOL_VERSION).contains(&version));
        }
    }
}
