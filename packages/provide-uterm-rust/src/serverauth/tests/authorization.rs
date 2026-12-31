// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The built-in authorization rules.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use proptest::prelude::*;

use super::super::*;
use super::{profile_of, session_named};
use crate::serverconfig::{
    ConnectionProfile, ProfileConnector, ProfileVisibility, SessionDefinition, Visibility,
};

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

/// A tunnel link of `s1`, as the server makes it.
fn link(role: Role) -> Principal {
    let mut link = who("share:s1:link", role);
    if role == Role::Admin {
        link.admin_session_scope = Some("s1".to_owned());
    } else {
        link.tunnel_share = true;
    }
    link
}

#[tokio::test]
async fn a_link_stands_beside_who_the_caller_is() {
    let service = AuthorizationService::default();
    let mine = session(Some("bob"), Visibility::Private);
    let (hijack, update) = (Capability::SessionHijack, Capability::SessionUpdate);
    let (control, share) = (link(Role::Admin), link(Role::Viewer));
    let eve = who("eve", Role::Operator);
    let bob = who("bob", Role::Operator);
    let root = who("root", Role::Admin);
    // Who, which link; may drive, may manage, may read without it; as whom.
    for (own, held, drives, manages, reads, role) in [
        (None, &control, true, false, false, Role::Admin),
        (None, &share, false, false, false, Role::Viewer),
        (Some(&eve), &control, true, false, false, Role::Admin),
        (Some(&eve), &share, false, false, false, Role::Viewer),
        (Some(&bob), &control, true, true, true, Role::Admin),
        (Some(&bob), &share, false, true, true, Role::Operator),
        (Some(&root), &share, true, true, true, Role::Admin),
    ] {
        let caller = Principal::with_link(own.cloned(), held.clone());
        let named = own.unwrap_or(held);
        assert_eq!(caller.subject_id, named.subject_id);
        assert_eq!(caller.is_only_a_link(), own.is_none());
        let told = format!("{caller:?}");
        assert!(service.can_read_session(&caller, &mine).await, "{told}");
        assert!(service.can_read_recording(&caller, &mine).await, "{told}");
        assert_eq!(
            [
                service.can_drive_session(&caller, &mine, hijack).await,
                service.can_mutate_session(&caller, &mine, update).await,
                service.can_mutate_session(&caller, &mine, hijack).await,
                service.can_read_session_without_link(&caller, &mine).await,
                service.is_admin(&caller).await,
            ],
            [
                drives,
                manages,
                own == Some(&root),
                reads,
                own == Some(&root)
            ],
            "{told}"
        );
        assert_eq!(service.resolve_browser_role(&caller, &mine).await, role);
    }
    assert!(!service.can_drive_session(&eve, &mine, hijack).await);
    assert!(!service.can_read_session(&eve, &mine).await);
}

/// A policy engine that lets everybody do everything.
struct Generous {
    admins: bool,
}

#[async_trait]
impl AuthorizationProvider for Generous {
    async fn capabilities_for(&self, _: &Principal) -> BTreeSet<Capability> {
        Capability::ALL.into()
    }
    async fn has_capability(&self, _: &Principal, _: Capability) -> bool {
        true
    }
    async fn is_admin(&self, _: &Principal) -> bool {
        self.admins
    }
    async fn is_owner(&self, _: &Principal, _: &SessionDefinition) -> bool {
        true
    }
    async fn can_read_session(&self, caller: &Principal, _: &SessionDefinition) -> bool {
        assert!(
            caller.link.is_none(),
            "the provider judges one identity at a time"
        );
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
    async fn can_read_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        true
    }
    async fn can_mutate_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        true
    }
    async fn resolve_browser_role(&self, _: &Principal, _: &SessionDefinition) -> Role {
        Role::Admin
    }
}

/// Whatever a policy engine says, and whoever owns such a session.
#[tokio::test]
async fn only_admins_have_to_do_with_a_ushell() {
    let bob = who("bob", Role::Operator);
    let root = who("root", Role::Admin);
    let confined = Principal {
        admin_session_scope: Some("s1".to_owned()),
        ..root.clone()
    };
    let control = link(Role::Admin);
    let held = |own: &Principal| Principal::with_link(Some(own.clone()), control.clone());
    let link_alone = Principal::with_link(None, control.clone());
    let ushell = SessionDefinition {
        connector_type: "ushell".to_owned(),
        ..session(Some("bob"), Visibility::Public)
    };
    let profile = ConnectionProfile {
        connector_type: ProfileConnector::Ushell,
        visibility: ProfileVisibility::Shared,
        ..profile_of("p1", "bob")
    };
    let (hijack, update) = (Capability::SessionHijack, Capability::SessionUpdate);
    for (caller, admin) in [
        (&bob, false),
        (&held(&bob), false),
        (&link_alone, false),
        (&confined, false),
        (&root, true),
        (&held(&root), true),
    ] {
        let service = AuthorizationService::default();
        let answers = [
            service.can_use_connector(caller, "ushell").await,
            service.can_use_connector(caller, " ushell\n").await,
            service.can_read_session(caller, &ushell).await,
            service.can_read_session_without_link(caller, &ushell).await,
            service.can_read_recording(caller, &ushell).await,
            service.can_mutate_session(caller, &ushell, update).await,
            service.can_drive_session(caller, &ushell, hijack).await,
            service.can_read_profile(caller, &profile).await,
            service.can_mutate_profile(caller, &profile).await,
        ];
        assert_eq!(answers, [admin; 9], "{caller:?}");
        let role = service.resolve_browser_role(caller, &ushell).await;
        assert_eq!(role == Role::Admin, admin, "{caller:?}");
        assert!(service.can_use_connector(caller, "shell").await);
        assert!(!service.is_owner(caller, &ushell).await);
    }
    // An engine that says yes to all but who is an admin.
    let service = AuthorizationService::new(Arc::new(Generous { admins: false }));
    assert!(!service.is_owner(&bob, &ushell).await);
    assert!(!service.can_read_session(&bob, &ushell).await);
    assert!(!service.can_mutate_profile(&bob, &profile).await);
    let role = service.resolve_browser_role(&bob, &ushell).await;
    assert_eq!(role, Role::Viewer);
}

/// An engine can refuse somebody, and lets nobody else in.
#[tokio::test]
async fn only_an_admin_of_the_server_sets_up_a_program() {
    let root = who("root", Role::Admin);
    let control = link(Role::Admin);
    let held = |own: &Principal| Principal::with_link(Some(own.clone()), control.clone());
    let of_a_tenant = Principal {
        tenant_id: Some("acme".to_owned()),
        ..root.clone()
    };
    let of_a_session = Principal {
        admin_session_scope: Some("s1".to_owned()),
        ..root.clone()
    };
    let bob = who("bob", Role::Operator);
    for (caller, may) in [
        (&root, true),
        (&held(&root), true),
        (&bob, false),
        (&held(&bob), false),
        (&of_a_tenant, false),
        (&of_a_session, false),
        (&Principal::with_link(None, control.clone()), false),
    ] {
        for (service, agrees) in [
            (AuthorizationService::default(), true),
            (engine(true), true),
            (engine(false), false),
        ] {
            for kind in ["pty", "pty_capture", " pty\n"] {
                let answer = service.can_set_up_connector(caller, kind).await;
                assert_eq!(answer, may && agrees, "{caller:?} {kind:?}");
            }
            assert!(service.can_set_up_connector(caller, "shell").await);
        }
    }
}

fn engine(admins: bool) -> AuthorizationService {
    AuthorizationService::new(Arc::new(Generous { admins }))
}

/// What is no person is not asked about, least of all by its name.
#[tokio::test]
async fn nobody_with_a_link_may_do_nothing_else() {
    let service = AuthorizationService::new(Arc::new(Generous { admins: true }));
    let nobody = Principal::with_link(None, link(Role::Admin));
    let somebody = Principal::with_link(Some(who("eve", Role::Viewer)), link(Role::Admin));
    let mine = session(Some("bob"), Visibility::Private);
    let profile = profile_of("p", "bob");
    let create = Capability::SessionCreate;
    for (caller, may) in [(&nobody, false), (&somebody, true)] {
        assert_eq!(service.is_admin(caller).await, may);
        assert_eq!(service.is_owner(caller, &mine).await, may);
        assert_eq!(service.has_capability(caller, create).await, may);
        assert_eq!(service.can_create_session(caller).await, may);
        assert_eq!(service.can_mutate_session(caller, &mine, create).await, may);
        assert_eq!(service.can_read_profile(caller, &profile).await, may);
        assert_eq!(service.can_mutate_profile(caller, &profile).await, may);
        assert_eq!(!service.capabilities_for(caller).await.is_empty(), may);
    }
}

#[tokio::test]
async fn public_visibility_does_not_change_tenant_membership() {
    let service = AuthorizationService::default();
    let mut target = session(None, Visibility::Private);
    target.tenant_id = Some("blue".to_owned());
    let mut profile = profile_of("p1", "owner");
    profile.tenant_id.clone_from(&target.tenant_id);

    for (tenant, role, member) in [
        (Some("blue"), Role::Viewer, true),
        (Some("green"), Role::Admin, false),
        (None, Role::Viewer, false),
        (None, Role::Admin, true),
    ] {
        let caller = Principal {
            tenant_id: tenant.map(str::to_owned),
            ..who("reader", role)
        };
        assert_eq!(service.profile_belongs(&caller, &profile).await, member);
        for visibility in [Visibility::Private, Visibility::Public] {
            target.visibility = visibility;
            assert_eq!(service.belongs(&caller, &target).await, member);
            assert_eq!(service.reaches(&caller, &target).await, member);
            assert_eq!(
                service.can_know_of(&caller, &target).await,
                member || visibility == Visibility::Public
            );
        }
    }
}

#[tokio::test]
async fn the_provider_receives_the_signed_in_identity_alone() {
    let service = AuthorizationService::new(Arc::new(Generous { admins: false }));
    let viewer = who("reader", Role::Viewer);
    let caller = Principal::with_link(Some(viewer), link(Role::Viewer));
    let target = session(None, Visibility::Public);
    assert!(
        service
            .can_read_session_without_link(&caller, &target)
            .await
    );
    assert!(caller.link.is_some());
}

#[tokio::test]
async fn a_public_live_view_does_not_share_the_recording() {
    let service = AuthorizationService::default();
    let viewer = who("reader", Role::Viewer);
    let mut target = session(None, Visibility::Public);
    target.tenant_id = Some("blue".to_owned());

    assert!(service.can_read_session(&viewer, &target).await);
    assert!(!service.can_read_recording(&viewer, &target).await);
    target.visibility = Visibility::Private;
    assert!(!service.can_read_session(&viewer, &target).await);
    assert!(!service.can_read_recording(&viewer, &target).await);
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
