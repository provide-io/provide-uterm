// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `BLAKE2b` digest parity and the invite lifecycle against the `CPython` corpora:
//! the Go port's `token_hash_golden.json` and the `TypeScript` port's
//! `tokenhash_golden.json` and `tunnelinvites_golden.json`.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use provide_uterm::tunnel::*;
use serde_json::{json, Value};

const GO: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/tunnel/testdata/token_hash_golden.json"
);
const HASH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/tokenhash_golden.json"
);
const INVITES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/tunnelinvites_golden.json"
);

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn list(value: &Value) -> &[Value] {
    value.as_array().expect("array")
}

#[test]
fn go_token_hash_corpus() {
    let doc = load(GO);
    let cases = list(&doc["cases"]);
    assert_eq!(cases.len(), 11);
    for case in cases {
        assert_eq!(
            hash_token(text(&case["plain"])),
            text(&case["blake2b_hex"]),
            "{case}"
        );
    }
}

#[test]
fn token_hash_corpus() {
    let doc = load(HASH);
    let (digests, store, verifications) = (
        list(&doc["digests"]),
        list(&doc["store_digests"]),
        list(&doc["verifications"]),
    );
    assert_eq!(
        (digests.len(), store.len(), verifications.len()),
        (18, 4, 9)
    );
    for case in digests {
        assert_eq!(
            blake2b_256_hex(text(&case["input"]).as_bytes()),
            text(&case["hex"])
        );
    }
    for case in store {
        assert_eq!(hash_token(text(&case["input"])), text(&case["hex"]));
    }
    for case in verifications {
        let got = verify_token(text(&case["plain"]), text(&case["stored"]));
        assert_eq!(Some(got), case["result"].as_bool(), "{case}");
    }
}

fn record(invite: Option<Invite>) -> Value {
    invite.map_or(Value::Null, |i| {
        json!({
            "session_id": i.session_id, "role": i.role.as_str(), "tunnel_token": i.tunnel_token,
            "expires_at": i.expires_at, "issued_ip": i.issued_ip,
        })
    })
}

/// Numbers in the corpus may be written as integers or floats.
fn normalized(mut value: Value) -> Value {
    if let Some(at) = value.get("expires_at").and_then(Value::as_f64) {
        value["expires_at"] = json!(at);
    }
    value
}

#[test]
fn invite_hashing_corpus() {
    let doc = load(INVITES);
    assert_eq!(doc["invite_ttl_s"].as_f64(), Some(INVITE_TTL_S));
    let (hashed, verified) = (list(&doc["hashed"]), list(&doc["verified"]));
    assert_eq!((hashed.len(), verified.len()), (6, 8));
    for case in hashed {
        assert_eq!(
            hash_token(text(&case["plain"])),
            text(&case["hash"]),
            "{case}"
        );
    }
    for case in verified {
        let got = verify_token(text(&case["plain"]), text(&case["stored_hash"]));
        assert_eq!(Some(got), case["matches"].as_bool(), "{case}");
    }
    let matches = list(&doc["matches_token_hash"]);
    assert_eq!(matches.len(), 3);
    for case in matches {
        let invite = Invite {
            session_id: "sess-1".into(),
            role: Role::Viewer,
            tunnel_token: text(&case["tunnel_token"]).into(),
            expires_at: 0.0,
            issued_ip: None,
        };
        let got = invite_matches_token_hash(&invite, text(&case["token_hash"]));
        assert_eq!(Some(got), case["matches"].as_bool(), "{case}");
    }
}

#[test]
fn invite_issue_corpus() {
    let doc = load(INVITES);
    let now = doc["now"].as_f64().unwrap();
    let issued = list(&doc["issued"]);
    assert_eq!(issued.len(), 4);
    for case in issued {
        let store = MemStore::new();
        let pair = store
            .issue_invites(InviteRequest {
                session_id: "sess-1",
                share_token: "share-token",
                control_token: "control-token",
                tunnel_expires_at: case["tunnel_expires_at"].as_f64().unwrap(),
                now,
                issued_ip: Some("203.0.113.7"),
            })
            .unwrap();
        assert_eq!(
            Some(pair.share.len() as u64),
            case["invite_length"].as_u64()
        );
        assert_ne!(pair.share, pair.control);
        let mut keys = vec![hash_token(&pair.share), hash_token(&pair.control)];
        keys.sort();
        assert_eq!(store.invite_keys(), keys);
        // "operator" sorts before "viewer".
        for (invite, want) in [&pair.control, &pair.share]
            .iter()
            .zip(list(&case["entries"]))
        {
            let got = store.invite_record(&hash_token(invite)).unwrap();
            assert_eq!(got, InviteRecord::from_json(want), "{case}");
        }
    }
}

#[test]
fn invite_consume_corpus() {
    let doc = load(INVITES);
    let consumed = list(&doc["consumed"]);
    assert_eq!(consumed.len(), 29);
    let now = doc["now"].as_f64().unwrap();
    let other = json!({
        "session_id": "sess-9", "role": "viewer", "tunnel_token": "share-token",
        "expires_at": now + 60.0, "issued_ip": "203.0.113.7",
    });
    for case in consumed {
        let store = MemStore::new();
        if !case["stored"].is_null() {
            store.put_invite(
                hash_token("invite-1"),
                InviteRecord::from_json(&case["stored"]),
            );
        }
        store.put_invite(hash_token("other-invite"), InviteRecord::from_json(&other));
        let redeem = || {
            store.consume_invite(
                text(&case["offered"]),
                text(&case["session_id"]),
                case["now"].as_f64().unwrap(),
            )
        };
        let (first, again) = (redeem(), redeem());
        assert_eq!(
            record(first),
            normalized(case["consumed"].clone()),
            "{case}"
        );
        assert_eq!(
            Some(again.is_some()),
            case["second_attempt_consumed"].as_bool()
        );
        assert_eq!(json!(store.invite_keys()), case["remaining_keys"], "{case}");
    }
}

#[test]
fn invite_sweep_and_discard_corpus() {
    let doc = load(INVITES);
    let now = doc["now"].as_f64().unwrap();
    let stored = |session: &str, expires: Value| {
        InviteRecord::from_json(&json!({
            "session_id": session, "role": "viewer", "tunnel_token": "share-token",
            "expires_at": expires,
        }))
    };
    let store = MemStore::new();
    for (key, expires) in [
        ("live", json!(now + 60.0)),
        ("at-the-instant", json!(now)),
        ("expired", json!(now - 1.0)),
        ("no-expiry", Value::Null),
        ("expiry-not-a-number", json!("soon")),
    ] {
        store.put_invite(key, stored("sess-1", expires));
    }
    store.sweep_expired(now);
    assert_eq!(json!(store.invite_keys()), doc["swept"]["remaining_keys"]);

    let store = MemStore::new();
    for (key, session) in [
        ("one", "sess-1"),
        ("two", "sess-1"),
        ("other", "sess-2"),
        ("unnamed", ""),
    ] {
        store.put_invite(key, stored(session, json!(now + 60.0)));
    }
    store.discard_invites_for_session("sess-1");
    assert_eq!(
        json!(store.invite_keys()),
        doc["discarded"]["remaining_keys"]
    );
}
