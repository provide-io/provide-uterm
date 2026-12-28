// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from the Go `tunnel` package.

use std::collections::HashSet;

use serde_json::json;

use super::*;

const NOW: f64 = 1000.0;

fn issue(store: &MemStore, session: &str, share: &str, expires: f64) -> InvitePair {
    store
        .issue_invites(InviteRequest {
            session_id: session,
            share_token: share,
            control_token: "control-tok",
            tunnel_expires_at: expires,
            now: NOW,
            issued_ip: Some("1.2.3.4"),
        })
        .expect("issue")
}

#[test]
fn hashing_and_verifying() {
    assert_eq!(hash_token(""), "");
    let abc = hash_token("abc");
    assert_eq!(abc, hash_token("abc"));
    assert_eq!(abc.len(), 64);
    assert_ne!(abc, hash_token("abz"));
    let h = hash_token("secret-token");
    assert!(verify_token("secret-token", &h));
    for (plain, stored) in [
        ("other", h.as_str()),
        ("", &h),
        ("secret-token", ""),
        ("", ""),
        ("secret-token", "deadbeef"),
    ] {
        assert!(!verify_token(plain, stored), "{plain:?}");
    }
    let huge = "x".repeat(MAX_TOKEN_BYTES + 1);
    assert!(!verify_token(&huge, &hash_token(&huge)));
}

#[test]
fn generated_tokens_are_unique_and_url_safe() {
    let mut seen = HashSet::new();
    for _ in 0..200 {
        let token = generate_token().expect("random");
        assert_eq!(token.len(), 43);
        assert!(token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert!(seen.insert(token));
    }
}

#[test]
fn token_record_crud() {
    let store = MemStore::new();
    assert_eq!(store.get_token("t1"), None);
    assert_eq!(store.delete_token("t1"), None);
    let record = TokenRecord {
        tunnel_type: "http".into(),
        share_page: "inspect".into(),
        ..TokenRecord::default()
    };
    store.put_token("t1", record.clone());
    assert_eq!(store.get_token("t1"), Some(record.clone()));
    let mut list = store.list_tokens();
    assert_eq!(list.len(), 1);
    list.clear();
    assert_eq!(store.delete_token("t1"), Some(record));
    assert_eq!(store.get_token("t1"), None);
}

#[test]
fn invites_grant_their_role_once() {
    let store = MemStore::new();
    let pair = issue(&store, "sess1", "share-tok", NOW + 3600.0);
    assert_ne!(pair.share, pair.control);
    let viewer = store
        .consume_invite(&pair.share, "sess1", NOW + 1.0)
        .expect("viewer");
    assert_eq!(
        (viewer.role, viewer.tunnel_token.as_str()),
        (Role::Viewer, "share-tok")
    );
    assert_eq!(viewer.issued_ip.as_deref(), Some("1.2.3.4"));
    assert_eq!(store.consume_invite(&pair.share, "sess1", NOW + 1.0), None);
    let operator = store
        .consume_invite(&pair.control, "sess1", NOW + 1.0)
        .expect("operator");
    assert_eq!(operator.role, Role::Operator);
    assert_eq!(operator.tunnel_token, "control-tok");
    assert!(invite_matches_token_hash(
        &operator,
        &hash_token("control-tok")
    ));
    assert!(!invite_matches_token_hash(&operator, &hash_token("nope")));
    for debug in [format!("{operator:?}"), format!("{pair:?}")] {
        assert!(!debug.contains("control-tok") && !debug.contains(&pair.control));
        assert!(debug.contains("REDACTED"));
    }
}

#[test]
fn expiry_is_clamped_to_the_tunnel_and_the_ttl() {
    let store = MemStore::new();
    let short = issue(&store, "s", "t", NOW + 10.0);
    assert_eq!(store.consume_invite(&short.share, "s", NOW + 11.0), None);
    let long = issue(&store, "s", "t", NOW + 100_000.0);
    assert!(store
        .consume_invite(&long.share, "s", NOW + 299.0)
        .is_some());
    assert_eq!(store.consume_invite(&long.control, "s", NOW + 301.0), None);
    let nan = issue(&store, "s", "t", NOW + 10.0);
    assert_eq!(store.consume_invite(&nan.share, "s", f64::NAN), None);
}

#[test]
fn rejections_burn_the_invite() {
    let store = MemStore::new();
    let pair = issue(&store, "sess1", "share-tok", NOW + 3600.0);
    let huge = "x".repeat(MAX_TOKEN_BYTES + 1);
    for bad in ["", "   ", "no-such-invite", &huge] {
        assert_eq!(store.consume_invite(bad, "sess1", NOW), None);
    }
    assert_eq!(store.consume_invite(&pair.share, "other", NOW), None);
    assert_eq!(store.consume_invite(&pair.share, "sess1", NOW), None);
    let blank = issue(&store, "sess1", "   ", NOW + 3600.0);
    assert_eq!(store.consume_invite(&blank.share, "sess1", NOW), None);
    store.put_invite(
        hash_token("raw"),
        InviteRecord {
            session_id: "sess1".into(),
            role: "bogus".into(),
            tunnel_token: "tok".into(),
            expires_at: Some(1e12),
            issued_ip: None,
        },
    );
    let debug = format!("{:?}", store.invite_record(&hash_token("raw")));
    assert!(debug.contains("REDACTED") && !debug.contains("\"tok\""));
    assert_eq!(store.consume_invite("raw", "sess1", 1.0), None);
}

#[test]
fn issue_rejects_bad_arguments_and_overflow() {
    let store = MemStore::new();
    let long = "s".repeat(MAX_ID_BYTES + 1);
    let request = InviteRequest {
        session_id: "s",
        share_token: "a",
        control_token: "b",
        tunnel_expires_at: NOW + 1.0,
        now: NOW,
        issued_ip: None,
    };
    for bad in [
        InviteRequest {
            session_id: &long,
            ..request
        },
        InviteRequest {
            now: f64::NAN,
            ..request
        },
        InviteRequest {
            tunnel_expires_at: f64::INFINITY,
            ..request
        },
    ] {
        assert!(matches!(
            store.issue_invites(bad),
            Err(TunnelError::InvalidParameter(_))
        ));
    }
    for i in 0..MAX_PENDING_INVITES {
        let record = InviteRecord {
            expires_at: Some(NOW + 5.0),
            ..InviteRecord::default()
        };
        store.put_invite(i.to_string(), record);
    }
    assert!(matches!(
        store.issue_invites(request),
        Err(TunnelError::TooManyInvites)
    ));
    // Once the backlog has expired, issuing sweeps it and succeeds.
    let later = InviteRequest {
        now: NOW + 6.0,
        ..request
    };
    assert!(store.issue_invites(later).is_ok());
    assert_eq!(store.invite_keys().len(), 2);
}

#[test]
fn discard_and_sweep() {
    let store = MemStore::new();
    let a = issue(&store, "a", "t", NOW + 3600.0);
    let b = issue(&store, "b", "t", NOW + 3600.0);
    store.discard_invites_for_session("a");
    assert_eq!(store.consume_invite(&a.share, "a", NOW), None);
    assert!(store.consume_invite(&b.share, "b", NOW).is_some());
    let stale = issue(&store, "stale", "t", NOW + 10.0);
    store.sweep_expired(NOW + 50.0);
    assert_eq!(
        store.consume_invite(&stale.share, "stale", NOW + 50.0),
        None
    );
    assert!(store.consume_invite(&b.control, "b", NOW + 50.0).is_some());
}

#[test]
fn stored_dicts_read_like_python() {
    let record = InviteRecord::from_json(&json!({
        "session_id": null, "role": true, "tunnel_token": 5,
        "expires_at": true, "issued_ip": null,
    }));
    assert_eq!(record.session_id, "None");
    assert_eq!(record.role, "True");
    assert_eq!(record.tunnel_token, "5");
    assert_eq!(record.expires_at, Some(1.0));
    assert_eq!(record.issued_ip, None);
    let empty = InviteRecord::from_json(&json!({"expires_at": "soon"}));
    assert_eq!(empty, InviteRecord::default());
    assert_eq!(Role::parse("Viewer"), None);
}

#[test]
fn concurrent_access() {
    let store = MemStore::new();
    std::thread::scope(|scope| {
        for _ in 0..16 {
            scope.spawn(|| {
                store.put_token("t", TokenRecord::default());
                let _ = store.get_token("t");
                let pair = issue(&store, "sess", "st", NOW + 10.0);
                store.consume_invite(&pair.share, "sess", NOW);
                store.sweep_expired(0.0);
                store.discard_invites_for_session("sess");
                store.delete_token("t");
            });
        }
    });
    assert_eq!(store.invite_keys().len(), 0);
}
