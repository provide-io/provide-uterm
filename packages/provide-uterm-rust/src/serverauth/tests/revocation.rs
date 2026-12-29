// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Share-viewer cutoffs.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use super::super::*;
use super::session_named;
use crate::serverconfig::{SessionDefinition, Visibility};

const LIMIT: usize = SHARE_VIEWER_REVOCATIONS_PER_PRINCIPAL_MAX;
const TTL: f64 = SHARE_VIEWER_REVOCATION_TTL_S;

fn subject(subject: &str, iat: Value) -> Principal {
    let mut principal = Principal::new(subject, [Role::Viewer]);
    if !iat.is_null() {
        principal.claims.insert("iat".to_owned(), iat);
    }
    principal
}

fn viewer(session: &str, iat: Value) -> Principal {
    subject(&format!("share:{session}:blackbetty:7"), iat)
}

fn public(id: &str) -> SessionDefinition {
    SessionDefinition {
        visibility: Visibility::Public,
        ..session_named(id)
    }
}

fn at(index: usize) -> f64 {
    f64::from(u32::try_from(index).unwrap())
}

/// Revokes and gives the evicted session.
fn revoke(service: &AuthorizationService, session: &str, now: f64, by: &str) -> Option<String> {
    let by = (by != "-").then_some(by);
    let revoked = service.revoke_share_viewers(session, now, by).unwrap();
    assert_eq!(revoked.cutoff.to_bits(), now.to_bits());
    revoked.evicted
}

fn many(service: &AuthorizationService, prefix: &str, count: usize, from: f64, by: &str) {
    for index in 0..count {
        revoke(service, &format!("{prefix}{index}"), from + at(index), by);
    }
}

fn held(service: &AuthorizationService) -> usize {
    service.share_viewer_revoked_sessions().len()
}

#[test]
fn who_is_a_share_viewer() {
    let roles = |roles: &[Role]| Principal::new("share:s1:x", roles.iter().copied());
    let mut scoped = roles(&[Role::Viewer]);
    scoped.admin_session_scope = Some("s1".to_owned());
    let mut tunnel = roles(&[Role::Viewer]);
    tunnel.tunnel_share = true;
    for (principal, is_one) in [
        (viewer("s1", json!(1)), true),
        (roles(&[]), true),
        (viewer("s2", json!(1)), false),
        (viewer("s1x", json!(1)), false),
        (roles(&[Role::Viewer, Role::Operator]), false),
        (roles(&[Role::Admin]), false),
        (scoped, false),
        (tunnel, false),
        (subject("alice", json!(1)), false),
    ] {
        assert_eq!(is_share_viewer(&principal, "s1"), is_one, "{principal:?}");
    }
}

#[test]
fn a_cutoff_refuses_older_tokens() {
    let service = AuthorizationService::default();
    assert!(!service.share_viewer_revoked(&viewer("s1", json!(1)), "s1"));
    assert_eq!(service.share_viewer_revocation("s1"), None);
    revoke(&service, "s1", 500.5, "-");
    assert_eq!(service.share_viewer_revocation("s1"), Some(500.5));
    for (iat, refused) in [
        (json!(499), true),
        (json!(500), true),
        (json!(500.5), true),
        (json!(501), false),
        (Value::Null, true),
        (json!("600"), true),
        (json!(true), true),
    ] {
        assert_eq!(
            service.share_viewer_revoked(&viewer("s1", iat.clone()), "s1"),
            refused,
            "{iat}"
        );
    }
    assert!(!service.share_viewer_revoked(&viewer("s2", json!(1)), "s2"));
    let mut admin = viewer("s1", json!(1));
    admin.roles = [Role::Admin].into();
    assert!(!service.share_viewer_revoked(&admin, "s1"));
    revoke(&service, "s1", 900.0, "-");
    assert!(service.share_viewer_revoked(&viewer("s1", json!(600)), "s1"));
}

#[test]
fn a_full_table_refuses_new_sessions() {
    let service = AuthorizationService::default();
    let base = 1e9;
    many(&service, "s", SHARE_VIEWER_REVOCATIONS_MAX, base, "-");
    revoke(&service, "s0", base + 1e4, "-");
    let full = service.revoke_share_viewers("overflow", base + 2e4, None);
    assert_eq!(full, Err(ShareViewerRevocationError::Full));
    assert_eq!(service.share_viewer_revocation("overflow"), None);
    assert_eq!(service.share_viewer_revocation("s1"), Some(base + 1.0));
    revoke(&service, "overflow", base + 1.0 + TTL + 0.5, "-");
    assert_eq!(service.share_viewer_revocation("s1"), None);
    assert_eq!(service.share_viewer_revocation("s0"), Some(base + 1e4));
}

struct AllowsReads;

#[async_trait]
impl AuthorizationProvider for AllowsReads {
    async fn capabilities_for(&self, _: &Principal) -> std::collections::BTreeSet<Capability> {
        Capability::ALL.into()
    }
    async fn has_capability(&self, _: &Principal, _: Capability) -> bool {
        true
    }
    async fn is_admin(&self, _: &Principal) -> bool {
        true
    }
    async fn is_owner(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_read_session(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_read_recording(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_create_session(&self, _: &Principal) -> bool {
        true
    }
    async fn can_mutate_session(
        &self,
        _: &Principal,
        _: &SessionDefinition,
        _: Capability,
    ) -> bool {
        true
    }
    async fn can_read_profile(
        &self,
        _: &Principal,
        _: &crate::serverconfig::ConnectionProfile,
    ) -> bool {
        true
    }
    async fn can_mutate_profile(
        &self,
        _: &Principal,
        _: &crate::serverconfig::ConnectionProfile,
    ) -> bool {
        true
    }
    async fn resolve_browser_role(&self, _: &Principal, _: &SessionDefinition) -> Role {
        Role::Admin
    }
}

#[tokio::test]
async fn no_provider_readmits_a_revoked_viewer() {
    let open = AuthorizationService::new(Arc::new(AllowsReads));
    assert_eq!(
        open.capabilities_for(&anonymous()).await.len(),
        Capability::ALL.len()
    );
    assert!(
        open.has_capability(&anonymous(), Capability::SessionDelete)
            .await
    );
    assert!(open.is_owner(&anonymous(), &public("s1")).await);
    for service in [AuthorizationService::default(), open] {
        let session = public("s1");
        let old = viewer("s1", json!(100));
        assert!(service.can_read_session(&old, &session).await);
        assert!(service.can_read_recording(&old, &session).await);
        revoke(&service, "s1", 200.0, "-");
        assert!(!service.can_read_session(&old, &session).await);
        assert!(!service.can_read_recording(&old, &session).await);
        let fresh = viewer("s1", json!(300));
        assert!(service.can_read_session(&fresh, &session).await);
        assert!(service.can_read_recording(&fresh, &session).await);
        let mut tunnel = subject("share:s1:viewer", Value::Null);
        tunnel.tunnel_share = true;
        assert!(service.can_read_session(&tunnel, &session).await);
    }
}

#[test]
fn cutoffs_age_out_and_can_be_forgotten() {
    let service = AuthorizationService::default();
    let cutoff = |id| service.share_viewer_revocation(id);
    revoke(&service, "old", 1000.0, "-");
    revoke(&service, "edge", 2000.0, "-");
    revoke(&service, "new", 2000.0 + TTL, "-");
    assert_eq!((cutoff("old"), cutoff("edge")), (None, Some(2000.0)));
    service.forget_share_viewers("edge");
    service.forget_share_viewers("never-revoked");
    assert_eq!(cutoff("edge"), None);
    assert!(cutoff("new").is_some());
    revoke(&service, "edge", 3000.0 + TTL, "-");
    assert!(cutoff("edge").is_some());
}

#[test]
fn a_principal_holds_at_most_its_cap() {
    let service = AuthorizationService::default();
    let cutoff = |id: &str| service.share_viewer_revocation(id);
    revoke(&service, "bobs", 1.0, "bob");
    revoke(&service, "admins", 1.0, "-");
    many(&service, "s", LIMIT, 100.0, "alice");
    // Moving one forward evicts nothing, and makes it the newest.
    assert_eq!(revoke(&service, "s0", 500.0, "alice"), None);
    assert_eq!(
        revoke(&service, "extra", 600.0, "alice").as_deref(),
        Some("s1")
    );
    assert_eq!((cutoff("s0"), cutoff("s1")), (Some(500.0), None));
    assert_eq!((cutoff("bobs"), cutoff("admins")), (Some(1.0), Some(1.0)));
    assert_eq!(held(&service), LIMIT + 2);
    many(&service, "u", LIMIT + 5, 700.0, "-");
    assert_eq!(
        cutoff("u0"),
        Some(700.0),
        "without a revoker there is no cap"
    );
}

#[test]
fn an_empty_revoker_is_capped_like_any_other() {
    let service = AuthorizationService::default();
    many(&service, "s", LIMIT, 100.0, "");
    assert_eq!(revoke(&service, "new", 400.0, "").as_deref(), Some("s0"));
    assert_eq!(held(&service), LIMIT);
}

#[test]
fn a_cutoff_stays_with_its_first_revoker() {
    let service = AuthorizationService::default();
    let cutoff = |id: &str| service.share_viewer_revocation(id);
    revoke(&service, "shared", 1.0, "alice");
    revoke(&service, "admins", 1.0, "-");
    revoke(&service, "shared", 5.0, "bob");
    revoke(&service, "admins", 5.0, "bob");
    many(&service, "b", LIMIT + 1, 10.0, "bob");
    assert_eq!(
        (cutoff("shared"), cutoff("admins"), cutoff("b0")),
        (Some(5.0), Some(5.0), None)
    );
    revoke(&service, "shared", 400.0, "-");
    many(&service, "a", LIMIT, 500.0, "alice");
    assert_eq!((cutoff("shared"), cutoff("a0")), (None, Some(500.0)));
}

#[test]
fn a_principal_at_its_cap_makes_its_own_room() {
    let service = AuthorizationService::default();
    many(&service, "a", LIMIT, 1e9, "alice");
    many(
        &service,
        "s",
        SHARE_VIEWER_REVOCATIONS_MAX - LIMIT,
        1e9 + 100.0,
        "-",
    );
    assert_eq!(
        revoke(&service, "a-new", 1e9 + 2e4, "alice").as_deref(),
        Some("a0")
    );
    assert_eq!(service.share_viewer_revocation("s0"), Some(1e9 + 100.0));
    let bob = service.revoke_share_viewers("b", 1e9 + 2e4, Some("bob"));
    assert_eq!(bob, Err(ShareViewerRevocationError::Full));
}

#[test]
fn ageing_and_forgetting_free_the_cap() {
    let service = AuthorizationService::default();
    revoke(&service, "old", 1.0, "alice");
    revoke(&service, "gone", 2.0 + TTL, "alice");
    service.forget_share_viewers("gone");
    many(&service, "s", LIMIT, 10.0 + TTL, "alice");
    assert_eq!(
        (service.share_viewer_revocation("s0"), held(&service)),
        (Some(10.0 + TTL), LIMIT)
    );
}

#[test]
fn a_subject_cutoff_is_for_that_subject() {
    let service = AuthorizationService::default();
    assert_eq!(
        service.revoke_share_viewer_subject("s1", "share:s1:a", 500.5),
        Ok(500.5)
    );
    let refused = |name: &str, iat: Value, session: &str| {
        service.share_viewer_revoked(&subject(name, iat), session)
    };
    for (iat, expected) in [(499, true), (500, true), (501, false)] {
        assert_eq!(refused("share:s1:a", json!(iat), "s1"), expected);
    }
    assert!(refused("share:s1:a", Value::Null, "s1"));
    assert!(!refused("share:s1:b", json!(1), "s1"));
    assert!(!refused("share:s1:a", json!(1), "s2"));
    assert_eq!(service.share_viewer_revocation("s1"), None);
    assert_eq!(
        service.share_viewer_subject_revocation("s2", "share:s1:a"),
        None
    );
    let mut operator = subject("share:s1:a", json!(1));
    operator.roles.insert(Role::Operator);
    assert!(!service.share_viewer_revoked(&operator, "s1"));
}

#[test]
fn the_later_cutoff_decides() {
    for (session, one, iat, refused) in [
        (500.0, 700.0, 600, true),
        (700.0, 500.0, 600, true),
        (500.0, 700.0, 701, false),
        (700.0, 500.0, 701, false),
    ] {
        let service = AuthorizationService::default();
        revoke(&service, "s1", session, "-");
        service
            .revoke_share_viewer_subject("s1", "share:s1:a", one)
            .unwrap();
        let principal = subject("share:s1:a", json!(iat));
        assert_eq!(service.share_viewer_revoked(&principal, "s1"), refused);
    }
}

#[test]
fn subject_tables_are_bounded() {
    const PER_SESSION: usize = SHARE_VIEWER_SUBJECT_REVOCATIONS_PER_SESSION_MAX;
    let service = AuthorizationService::default();
    let one = |session: usize, index: usize, now: f64| {
        let session = format!("s{session}");
        let subject = format!("share:{session}:{index}");
        service.revoke_share_viewer_subject(&session, &subject, now)
    };
    let sessions = SHARE_VIEWER_SUBJECT_REVOCATIONS_MAX / PER_SESSION;
    for session in 0..sessions {
        for index in 0..PER_SESSION {
            one(session, index, 1e9).unwrap();
        }
    }
    assert_eq!(
        one(0, PER_SESSION, 1e9),
        Err(ShareViewerRevocationError::SessionFull)
    );
    assert_eq!(one(sessions, 0, 1e9), Err(ShareViewerRevocationError::Full));
    assert_eq!(
        one(0, 0, 1e9 + 5.0),
        Ok(1e9 + 5.0),
        "a held subject moves forward"
    );
    // Everything but that one ages out, and frees the slots.
    assert!(one(0, PER_SESSION, 1e9 + 4.0 + TTL).is_ok());
    assert!(service
        .share_viewer_subject_revocation("s0", "share:s0:0")
        .is_some());
    assert_eq!(
        service.share_viewer_subject_revocation("s1", "share:s1:0"),
        None
    );
    assert_eq!(service.share_viewer_revoked_sessions(), ["s0"]);
}

#[test]
fn a_session_cutoff_takes_the_subject_cutoffs_it_covers() {
    let service = AuthorizationService::default();
    for (index, now) in [(1, 100.0), (2, 200.0), (3, 300.0)] {
        let subject = format!("share:s1:{index}");
        service
            .revoke_share_viewer_subject("s1", &subject, now)
            .unwrap();
    }
    service
        .revoke_share_viewer_subject("s2", "share:s2:1", 100.0)
        .unwrap();
    revoke(&service, "s1", 200.0, "alice");
    let cutoff = |session: &str, index: u8| {
        service.share_viewer_subject_revocation(session, &format!("share:{session}:{index}"))
    };
    assert_eq!((cutoff("s1", 1), cutoff("s1", 2)), (None, None));
    assert_eq!(
        (cutoff("s1", 3), cutoff("s2", 1)),
        (Some(300.0), Some(100.0))
    );
    assert_eq!(service.share_viewer_revoked_sessions(), ["s1", "s2"]);
    service.forget_share_viewers("s1");
    assert_eq!((cutoff("s1", 3), cutoff("s2", 1)), (None, Some(100.0)));
    assert_eq!(service.share_viewer_revoked_sessions(), ["s2"]);
}

#[test]
fn a_refused_revocation_changes_nothing() {
    let service = AuthorizationService::default();
    many(&service, "s", SHARE_VIEWER_REVOCATIONS_MAX, 1e9, "-");
    service
        .revoke_share_viewer_subject("x", "share:x:1", 1.0)
        .unwrap();
    assert!(service.revoke_share_viewers("x", 1e9, None).is_err());
    assert_eq!(
        service.share_viewer_subject_revocation("x", "share:x:1"),
        Some(1.0)
    );
}

#[test]
fn share_subjects() {
    for (subject, is_one) in [
        ("share:s1:a", true),
        ("share:s1:", false),
        ("share:s1", false),
        ("share:s2:a", false),
        ("share:s1x:a", false),
        ("alice", false),
    ] {
        assert_eq!(is_share_subject_of(subject, "s1"), is_one, "{subject}");
    }
    let long = |length: usize| format!("share:s1:{}", "é".repeat(length));
    assert!(is_share_subject_of(&long(251), "s1"));
    assert!(!is_share_subject_of(&long(252), "s1"));
}

#[test]
fn a_check_always_sees_one_of_the_cutoffs() {
    let service = Arc::new(AuthorizationService::default());
    let principal = subject("share:s1:a", json!(1));
    service
        .revoke_share_viewer_subject("s1", "share:s1:a", 1e9)
        .unwrap();
    let revoking = service.clone();
    let writer = std::thread::spawn(move || {
        for index in 0..2000 {
            revoke(&revoking, "s1", 1e9 + f64::from(index), "-");
        }
    });
    while !writer.is_finished() {
        assert!(service.share_viewer_revoked(&principal, "s1"));
    }
    writer.join().unwrap();
}
