// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! No sequence of operations under one tenant observes or changes another's
//! targets, and no input makes the parsers panic.

// Reason: a broken fixture should stop the test where it broke.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;

use jiff::Timestamp;
use proptest::prelude::*;
use provide_uterm::controlplane::{bootstrap, Config};
use provide_uterm::graphical::{
    parse_litevirt_endpoint, parse_rfb_endpoint, ControlPlaneRegistry, Definition, ErrorCode,
    GraphicalError, InMemoryRegistry, Registry, Scope,
};

const TENANTS: [&str; 3] = ["acme", "beta", "gamma"];
const IDS: [&str; 4] = ["gt-1", "gt-2", "gt-3", "gt-4"];

/// One call, made under the scope of `caller`.
#[derive(Debug, Clone)]
struct Call {
    caller: &'static str,
    id: &'static str,
    kind: Kind,
}

#[derive(Debug, Clone)]
enum Kind {
    Get,
    List,
    Create(Payload),
    Update(Payload),
    Delete,
}

/// A payload, claiming to belong to `owner`.
#[derive(Debug, Clone)]
struct Payload {
    owner: &'static str,
    name: String,
    secret: Option<String>,
}

fn payload() -> impl Strategy<Value = Payload> {
    (
        proptest::sample::select(&["acme", "beta", "gamma", ""][..]),
        any::<String>(),
        proptest::option::of(any::<String>()),
    )
        .prop_map(|(owner, name, secret)| Payload {
            owner,
            name,
            secret,
        })
}

fn call() -> impl Strategy<Value = Call> {
    let kind = prop_oneof![
        1 => Just(Kind::Get),
        1 => Just(Kind::List),
        3 => payload().prop_map(Kind::Create),
        2 => payload().prop_map(Kind::Update),
        1 => Just(Kind::Delete),
    ];
    let caller = proptest::sample::select(&TENANTS[..]);
    let id = proptest::sample::select(&IDS[..]);
    (caller, id, kind).prop_map(|(caller, id, kind)| Call { caller, id, kind })
}

fn definition(id: &str, payload: &Payload) -> Definition {
    Definition {
        target_id: id.to_owned(),
        tenant_id: payload.owner.to_owned(),
        display_name: payload.name.clone(),
        protocol: "memory".to_owned(),
        secret: payload.secret.clone(),
        created_at: Timestamp::UNIX_EPOCH,
        ..Definition::default()
    }
}

fn scope(tenant: &str) -> Scope {
    Scope::for_tenant(tenant).expect("a tenant scope")
}

/// Everything in the registry, as each tenant sees it.
fn views(registry: &dyn Registry) -> BTreeMap<&'static str, Vec<Definition>> {
    TENANTS
        .iter()
        .map(|tenant| (*tenant, registry.list(&scope(tenant)).expect("list")))
        .collect()
}

fn registries() -> Vec<Box<dyn Registry>> {
    let clock = || Timestamp::UNIX_EPOCH;
    let mut out: Vec<Box<dyn Registry>> = vec![Box::new(InMemoryRegistry::with_clock(clock))];
    for config in [Config::default(), Config::sqlite(":memory:")] {
        let engine = bootstrap::new(config);
        engine.migrate().expect("migrate");
        out.push(Box::new(ControlPlaneRegistry::with_clock(engine, clock)));
    }
    out
}

/// Makes the call, returning the targets and the error code it answered with.
fn make(registry: &dyn Registry, call: &Call) -> (Vec<Definition>, Option<ErrorCode>) {
    let scope = scope(call.caller);
    let one = |result: Result<Definition, GraphicalError>| result.map(|target| vec![target]);
    let result = match &call.kind {
        Kind::Get => registry
            .get(&scope, call.id)
            .map(|target| target.into_iter().collect()),
        Kind::List => registry.list(&scope),
        Kind::Create(payload) => one(registry.create(&scope, &definition(call.id, payload))),
        Kind::Update(payload) => one(registry.update(&scope, &definition(call.id, payload))),
        Kind::Delete => registry.delete(&scope, call.id).map(|()| Vec::new()),
    };
    match result {
        Ok(targets) => (targets, None),
        Err(error) => (Vec::new(), Some(error.code)),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn a_tenant_neither_sees_nor_touches_anothers_targets(
        seeded in proptest::option::of((proptest::sample::select(&IDS[..]), payload())),
        calls in proptest::collection::vec(call(), 1..25),
    ) {
        let registries = registries();
        if let Some((id, payload)) = &seeded {
            for registry in &registries {
                registry.add_static(&definition(id, payload)).expect("add_static");
            }
        }
        let mut before = views(registries[0].as_ref());
        for call in &calls {
            let answers: Vec<_> = registries
                .iter()
                .map(|registry| make(registry.as_ref(), call))
                .collect();
            // The three registries are models of one another.
            prop_assert_eq!(&answers[0], &answers[1]);
            prop_assert_eq!(&answers[0], &answers[2]);
            for target in &answers[0].0 {
                prop_assert_eq!(&target.tenant_id, call.caller);
            }
            let after = views(registries[0].as_ref());
            for (tenant, targets) in &after {
                prop_assert!(targets.iter().all(|target| target.tenant_id == *tenant));
                if *tenant != call.caller {
                    prop_assert_eq!(Some(targets), before.get(tenant));
                }
            }
            prop_assert_eq!(&after, &views(registries[2].as_ref()));
            before = after;
        }
    }

    #[test]
    fn parsing_any_endpoint_yields_a_usable_one_or_an_error(text in "\\PC*|[\\[\\]%@:/v.0-9a-f \t\n]{0,24}") {
        for parsed in [parse_rfb_endpoint(Some(&text)), parse_litevirt_endpoint(Some(&text))] {
            match parsed {
                Ok((host, port)) => prop_assert!(!host.is_empty() && port > 0),
                Err(error) => prop_assert_eq!(error.code, ErrorCode::Invalid),
            }
        }
    }

    #[test]
    fn a_host_and_port_parse_the_same_with_or_without_a_scheme(host in "[a-z][a-z0-9.-]{0,20}", port in 1..=u16::MAX) {
        let expected = Ok((host.clone(), port));
        prop_assert_eq!(&parse_rfb_endpoint(Some(&format!("{host}:{port}"))), &expected);
        prop_assert_eq!(&parse_rfb_endpoint(Some(&format!("rfb://{host}:{port}"))), &expected);
        prop_assert_eq!(&parse_litevirt_endpoint(Some(&format!("{host}:{port}"))), &expected);
    }

    #[test]
    fn a_public_copy_never_carries_a_secret(secret in "[A-Z]{12,20}", name in "[a-z]{0,8}") {
        let reference = Some(format!("env:{secret}"));
        let target = Definition {
            target_id: "gt-1".to_owned(),
            display_name: name,
            secret: Some(secret.clone()),
            ca_secret_ref: reference.clone(),
            client_cert_secret_ref: reference.clone(),
            client_key_secret_ref: reference,
            ..Definition::default()
        };
        let wire = serde_json::to_string(&target.public_copy()).expect("serializes");
        prop_assert!(!wire.contains(&secret));
        let debug = format!("{target:?}");
        prop_assert!(!debug.contains(&secret));
    }
}
