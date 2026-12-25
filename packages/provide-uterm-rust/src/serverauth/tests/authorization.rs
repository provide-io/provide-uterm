// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The built-in authorization rules.

use std::collections::BTreeSet;

use proptest::prelude::*;

use super::super::*;
use super::{profile_of, session_named};
use crate::serverconfig::{ProfileVisibility, SessionDefinition, Visibility};

fn session(owner: Option<&str>, visibility: Visibility) -> SessionDefinition {
    SessionDefinition {
        owner: owner.map(str::to_owned),
        visibility,
        ..session_named("s1")
    }
}

fn who(subject: &str, role: Role) -> Principal {
    Principal::new(subject, [role])
}

#[test]
fn capabilities_have_names() {
    for one in Capability::ALL {
        assert_eq!(one.as_str().parse(), Ok(one));
    }
    assert!("session.fly".parse::<Capability>().is_err());
}

#[tokio::test]
async fn changing_a_session_takes_ownership_or_an_admin() {
    let service = AuthorizationService::default();
    let owned = session(Some("bob"), Visibility::Public);
    let change = Capability::SessionUpdate;
    for (principal, allowed) in [
        (who("root", Role::Admin), true),
        (who("bob", Role::Operator), true),
        (who("bob", Role::Viewer), false),
        (who("eve", Role::Operator), false),
    ] {
        assert_eq!(
            service.can_mutate_session(&principal, &owned, change).await,
            allowed
        );
    }
    let unowned = session(None, Visibility::Public);
    assert!(
        !service
            .can_mutate_session(&who("", Role::Operator), &unowned, change)
            .await
    );
    assert!(
        service
            .can_create_session(&who("eve", Role::Operator))
            .await
    );
    assert!(!service.can_create_session(&who("eve", Role::Viewer)).await);
    assert!(service.has_role(&who("eve", Role::Viewer), Role::Viewer));
}

#[tokio::test]
async fn a_session_admin_is_one_for_that_session_only() {
    let service = AuthorizationService::default();
    let mut operator = who("share:s1:operator", Role::Admin);
    operator.admin_session_scope = Some("s1".to_owned());
    let mine = session(Some("bob"), Visibility::Private);
    let other = SessionDefinition {
        session_id: "s2".to_owned(),
        ..mine.clone()
    };
    let hijack = Capability::SessionHijack;
    assert!(service.can_read_session(&operator, &mine).await);
    assert!(service.can_mutate_session(&operator, &mine, hijack).await);
    assert_eq!(
        service.resolve_browser_role(&operator, &mine).await,
        Role::Admin
    );
    assert!(!service.is_admin(&operator).await);
    assert!(!service.can_read_session(&operator, &other).await);
    assert!(!service.can_mutate_session(&operator, &other, hijack).await);
    assert_eq!(
        service.resolve_browser_role(&operator, &other).await,
        Role::Viewer
    );
}

#[tokio::test]
async fn browser_roles() {
    let service = AuthorizationService::default();
    let public = session(Some("bob"), Visibility::Public);
    for (principal, role) in [
        (who("root", Role::Admin), Role::Admin),
        (who("eve", Role::Operator), Role::Operator),
        (who("bob", Role::Viewer), Role::Operator),
        (who("eve", Role::Viewer), Role::Viewer),
    ] {
        assert_eq!(
            service.resolve_browser_role(&principal, &public).await,
            role
        );
    }
    let private = session(None, Visibility::Private);
    let role = service
        .resolve_browser_role(&who("eve", Role::Operator), &private)
        .await;
    assert_eq!(role, Role::Viewer);
}

#[tokio::test]
async fn profiles() {
    let service = AuthorizationService::default();
    let mut profile = profile_of("p1", "bob");
    profile.visibility = ProfileVisibility::Private;
    for (principal, allowed) in [
        (who("bob", Role::Viewer), true),
        (who("root", Role::Admin), true),
        (who("eve", Role::Operator), false),
    ] {
        assert_eq!(
            service.can_read_profile(&principal, &profile).await,
            allowed
        );
        assert_eq!(
            service.can_mutate_profile(&principal, &profile).await,
            allowed
        );
    }
    profile.visibility = ProfileVisibility::Shared;
    let eve = who("eve", Role::Viewer);
    assert!(service.can_read_profile(&eve, &profile).await);
    assert!(!service.can_mutate_profile(&eve, &profile).await);
}

#[tokio::test]
async fn recordings_have_their_own_capability() {
    let service = AuthorizationService::default();
    let public = session(None, Visibility::Public);
    let mut viewer = who("eve", Role::Viewer);
    assert!(service.can_read_recording(&viewer, &public).await);
    viewer.scopes = ["session.read".to_owned()].into();
    assert!(service.can_read_session(&viewer, &public).await);
    assert!(!service.can_read_recording(&viewer, &public).await);
}

fn role() -> impl Strategy<Value = Role> {
    prop::sample::select(Role::ALL.to_vec())
}

proptest! {
    /// A higher role can do all a lower one can, and a scope only narrows.
    #[test]
    fn capabilities_grow_with_the_role_and_shrink_with_scopes(
        low in role(),
        high in role(),
        scopes in prop::collection::btree_set("session\\.read|session\\.control\\.[a-z]{4,6}|\\*|x", 0..4),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let of = |role, scopes: &BTreeSet<String>| {
            let mut principal = Principal::new("p", [role]);
            principal.scopes.clone_from(scopes);
            runtime.block_on(LocalAuthorizationProvider.capabilities_for(&principal))
        };
        let none = BTreeSet::new();
        prop_assert!(low > high || of(low, &none).is_subset(&of(high, &none)));
        let scoped = of(low, &scopes);
        prop_assert!(scoped.is_subset(&of(low, &none)));
        let narrowed = !scopes.is_empty() && !scopes.contains("*");
        prop_assert!(!narrowed || scoped.iter().all(|one| scopes.contains(one.as_str())));
    }
}

/// What the service passes on is the provider's answer, no less than yes and
/// no more than no.
#[tokio::test]
async fn the_service_answers_as_its_provider_does() {
    let service = AuthorizationService::default();
    let owned = session(Some("bob"), Visibility::Private);
    let (bob, eve) = (who("bob", Role::Operator), who("eve", Role::Viewer));
    for (principal, capable, owner) in [(&bob, true, true), (&eve, false, false)] {
        let capability = Capability::SessionCreate;
        assert_eq!(service.has_capability(principal, capability).await, capable);
        let provider = LocalAuthorizationProvider;
        assert_eq!(
            provider.has_capability(principal, capability).await,
            capable
        );
        assert_eq!(service.is_owner(principal, &owned).await, owner);
        assert_eq!(service.has_role(principal, Role::Operator), capable);
        assert!(!service.has_role(principal, Role::Admin));
    }
    assert_eq!(
        Capability::SessionCreate.to_string(),
        "session.control.create"
    );
    assert_eq!(Role::Admin.to_string(), "admin");
}
