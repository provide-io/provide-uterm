// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Go port's target, scope and registry suites. The registry tests run on
//! the volatile registry and on the durable one over both engines.

use jiff::Timestamp;
use serde_json::{json, Map, Value};

use super::*;
use crate::controlplane::limits::MAX_GRAPHICAL_TARGETS;
use crate::controlplane::{bootstrap, Config};

const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

pub(super) fn tenant(tenant_id: &str) -> Scope {
    Scope::for_tenant(tenant_id).unwrap()
}

/// A scope that is neither a tenant's nor the system's.
pub(super) const BROKEN: Scope = Scope {
    tenant_id: None,
    is_system: false,
};

pub(super) fn def(target_id: &str, tenant_id: &str) -> Definition {
    Definition {
        target_id: target_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        display_name: "console".to_owned(),
        protocol: "memory".to_owned(),
        ..Definition::default()
    }
}

fn rfb(target_id: &str) -> Definition {
    Definition {
        target_id: target_id.to_owned(),
        endpoint: Some("vm.local:5900".to_owned()),
        ..Definition::default()
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// Fails unless `result` carries `code`.
#[track_caller]
pub(super) fn wants<T: std::fmt::Debug>(result: Result<T, GraphicalError>, code: ErrorCode) {
    assert_eq!(result.unwrap_err().code, code);
}

/// Every registry, each with the [`NOW`] clock.
fn each_registry(test: impl Fn(&dyn Registry)) {
    test(&InMemoryRegistry::with_clock(|| NOW));
    for config in [Config::default(), Config::sqlite(":memory:")] {
        let engine = bootstrap::new(config);
        engine.migrate().unwrap();
        test(&ControlPlaneRegistry::with_clock(engine, || NOW));
    }
}

fn ids(targets: &[Definition]) -> Vec<&str> {
    targets.iter().map(|t| t.target_id.as_str()).collect()
}

// Definitions.

#[test]
fn validating_normalizes_the_endpoint() {
    let mut target = rfb("gt-1");
    target.endpoint = Some("dns:///rfb://VM.local:5900/path".to_owned());
    target.validate().unwrap();
    assert_eq!(target.endpoint.as_deref(), Some("vm.local:5900"));

    target.protocol = "litevirt".to_owned();
    target.endpoint = Some("dns:///vm.local:9000".to_owned());
    target.config = object(json!({"vm_name": "vm1"}));
    target.validate().unwrap();
    assert_eq!(target.endpoint.as_deref(), Some("vm.local:9000"));
    for near in [" rfb", "rfb\n", "RFB", ""] {
        target.protocol = near.to_owned();
        assert!(target.validate().is_err(), "{near:?}");
    }
}

#[test]
fn an_in_process_target_needs_no_endpoint() {
    def("gt-1", "acme").validate().unwrap();
}

#[test]
fn invalid_definitions_name_the_field() {
    type Change = Box<dyn Fn(&mut Definition)>;
    let text = |length: usize| Some("x".repeat(length));
    let cases: Vec<(&str, Change)> = vec![
        (
            "target_id must be a safe identifier",
            Box::new(|t| t.target_id = "bad id!".to_owned()),
        ),
        (
            "target_id must be a safe identifier",
            Box::new(|t| t.target_id = "x".repeat(129)),
        ),
        (
            "unsupported protocol",
            Box::new(|t| t.protocol = "vnc".to_owned()),
        ),
        (
            "endpoint is required for protocol rfb",
            Box::new(|t| t.endpoint = None),
        ),
        ("width out of range", Box::new(|t| t.width = 0)),
        ("width out of range", Box::new(|t| t.width = 8193)),
        ("height out of range", Box::new(|t| t.height = 0)),
        ("height out of range", Box::new(|t| t.height = i64::MIN)),
        (
            "tenant_id is invalid",
            Box::new(|t| t.tenant_id = "bad tenant!".to_owned()),
        ),
        (
            "invalid secret reference syntax",
            Box::new(|t| t.ca_secret_ref = Some("http://evil".to_owned())),
        ),
        (
            "invalid secret reference syntax",
            Box::new(|t| t.client_cert_secret_ref = Some("env:1X".to_owned())),
        ),
        (
            "invalid secret reference syntax",
            Box::new(|t| t.client_key_secret_ref = Some("file:x".to_owned())),
        ),
        (
            "field is too long",
            Box::new(move |t| t.secret = text(16 * 1024 + 1)),
        ),
        (
            "field is too long",
            Box::new(|t| t.display_name = "x".repeat(4097)),
        ),
        (
            "field is too long",
            Box::new(|t| t.tenant_id = " ".repeat(4097)),
        ),
        (
            "config is too large",
            Box::new(|t| t.config = object(json!({"k": "x".repeat(65536)}))),
        ),
    ];
    for (message, change) in cases {
        let mut target = rfb("gt-1");
        change(&mut target);
        let error = target.validate().unwrap_err();
        assert_eq!((error.code, error.message), (ErrorCode::Invalid, message));
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn valid_secret_references_pass() {
    let mut target = rfb("gt-1");
    target.tenant_id = "acme".to_owned();
    target.ca_secret_ref = Some("env:CA_BUNDLE".to_owned());
    target.client_cert_secret_ref = Some("file:/certs/client.pem".to_owned());
    target.client_key_secret_ref = Some("env:CLIENT_KEY".to_owned());
    target.validate().unwrap();
}

#[test]
fn an_overlong_endpoint_is_refused() {
    let long = format!("{}:5900", "a".repeat(2048));
    assert!(parse_rfb_endpoint(Some(&long)).is_err());
    assert!(parse_litevirt_endpoint(Some(&long)).is_err());
}

#[test]
fn what_leaves_the_server_has_no_secrets() {
    const SECRET: &str = "hunter2-hunter2";
    let target = Definition {
        secret: Some(SECRET.to_owned()),
        ca_secret_ref: Some(format!("env:{SECRET}")),
        client_cert_secret_ref: Some(format!("env:{SECRET}")),
        client_key_secret_ref: Some(format!("env:{SECRET}")),
        created_by: Some("alice".to_owned()),
        config: object(json!({"vm_name": "vm1"})),
        ..rfb("gt-1")
    };
    let shown = format!("{target:?}");
    assert!(!shown.contains("hunter2"), "{shown}");

    let public = target.public_copy();
    for wire in [
        serde_json::to_string(&public).unwrap(),
        Value::Object(public.to_wire()).to_string(),
    ] {
        assert!(!wire.contains("secret"), "{wire}");
        assert!(!wire.contains("hunter2"), "{wire}");
        assert!(wire.contains("vm.local:5900") && wire.contains("vm1"));
    }
    assert_eq!(public.definition().created_by.as_deref(), Some("alice"));
    assert_eq!(target.secret.as_deref(), Some(SECRET));
}

#[test]
fn wire_times_read_like_pythons() {
    for (at, text) in [
        ("2026-01-02T03:04:05Z", "2026-01-02T03:04:05+00:00"),
        (
            "2026-01-02T03:04:05.000120Z",
            "2026-01-02T03:04:05.000120+00:00",
        ),
        ("1969-12-31T23:59:59.5Z", "1969-12-31T23:59:59.500000+00:00"),
    ] {
        let mut target = def("gt-1", "");
        target.created_at = at.parse().unwrap();
        assert_eq!(target.to_wire()["created_at"], text);
    }
}

// Scopes.

#[test]
fn scopes_permit_only_their_own() {
    assert_eq!(Scope::for_tenant("   "), None);
    let system = Scope::system();
    assert!(system.is_valid() && system.is_system() && system.permits("anything"));
    assert_eq!(system.tenant_id(), None);
    let acme = tenant("acme");
    assert_eq!(acme.tenant_id(), Some("acme"));
    assert!(acme.permits("acme"));
    assert!(!acme.permits("beta") && !acme.permits("") && !acme.permits("ACME"));
    let both = Scope {
        tenant_id: Some("acme".to_owned()),
        is_system: true,
    };
    for broken in [BROKEN, both] {
        assert!(!broken.is_valid() && !broken.permits("acme") && !broken.permits(""));
    }
}

// Registries.

#[test]
fn a_created_target_reads_back() {
    each_registry(|registry| {
        let scope = tenant("acme");
        let mut target = rfb("gt-1");
        target.tenant_id = "acme".to_owned();
        target.secret = Some("hunter2".to_owned());
        target.config = object(json!({"z": [1, 2.5, null], "a": {"é": true}}));
        target.updated_by = Some("ops".to_owned());
        let created = registry.create(&scope, &target).unwrap();
        assert_eq!(created.created_at, NOW);
        let read = registry.get(&scope, "gt-1").unwrap().unwrap();
        assert_eq!(read, created);
    });
}

#[test]
fn tenants_are_isolated() {
    each_registry(|registry| {
        let (acme, beta) = (tenant("acme"), tenant("beta"));
        registry.create(&acme, &def("gt-a", "acme")).unwrap();
        assert_eq!(registry.get(&beta, "gt-a").unwrap(), None);
        assert_eq!(registry.list(&beta).unwrap(), []);
        // The payload claims beta, but the stored target is acme's.
        wants(
            registry.update(&beta, &def("gt-a", "beta")),
            ErrorCode::Forbidden,
        );
        wants(
            registry.update(&acme, &def("gt-a", "beta")),
            ErrorCode::Forbidden,
        );
        wants(
            registry.create(&acme, &def("gt-x", "beta")),
            ErrorCode::Forbidden,
        );
        wants(
            registry.create(&acme, &def("gt-x", "")),
            ErrorCode::Forbidden,
        );
        wants(registry.delete(&beta, "gt-a"), ErrorCode::Forbidden);
        assert_eq!(ids(&registry.list(&acme).unwrap()), ["gt-a"]);
        registry.delete(&acme, "gt-a").unwrap();
        assert_eq!(registry.get(&acme, "gt-a").unwrap(), None);
        wants(registry.delete(&acme, "gt-a"), ErrorCode::NotFound);
    });
}

#[test]
fn bad_and_duplicate_targets_are_refused() {
    each_registry(|registry| {
        let scope = tenant("acme");
        let mut bad = def("gt-a", "acme");
        bad.width = 0;
        wants(registry.create(&scope, &bad), ErrorCode::Invalid);
        registry.create(&scope, &def("gt-a", "acme")).unwrap();
        wants(
            registry.create(&scope, &def("gt-a", "acme")),
            ErrorCode::AlreadyExists,
        );
        wants(registry.update(&scope, &bad), ErrorCode::Invalid);
        wants(
            registry.update(&scope, &def("ghost", "acme")),
            ErrorCode::NotFound,
        );
    });
}

#[test]
fn updating_keeps_the_creation_stamps() {
    each_registry(|registry| {
        let scope = tenant("acme");
        let mut original = def("gt-1", "acme");
        original.created_by = Some("alice".to_owned());
        registry.create(&scope, &original).unwrap();
        let mut next = def("gt-1", "acme");
        next.display_name = "renamed".to_owned();
        next.created_by = Some("mallory".to_owned());
        next.updated_by = Some("ops".to_owned());
        let updated = registry.update(&scope, &next).unwrap();
        assert_eq!(updated.display_name, "renamed");
        assert_eq!(updated.created_by.as_deref(), Some("alice"));
        assert_eq!(updated.created_at, NOW);
        assert_eq!(updated.updated_at, Some(NOW));
        assert_eq!(updated.updated_by.as_deref(), Some("ops"));
        assert_eq!(registry.get(&scope, "gt-1").unwrap(), Some(updated));
    });
}

#[test]
fn seeded_targets_are_immutable_and_win() {
    each_registry(|registry| {
        let (acme, beta) = (tenant("acme"), tenant("beta"));
        registry.create(&acme, &def("gt-s", "acme")).unwrap();
        let mut seeded = def("gt-s", "acme");
        seeded.display_name = "seeded".to_owned();
        registry.add_static(&seeded).unwrap();

        let read = registry.get(&acme, "gt-s").unwrap().unwrap();
        assert!(read.is_system && read.display_name == "seeded");
        assert_eq!(registry.list(&acme).unwrap(), [read]);
        wants(
            registry.create(&acme, &def("gt-s", "acme")),
            ErrorCode::AlreadyExists,
        );
        wants(
            registry.update(&acme, &def("gt-s", "acme")),
            ErrorCode::Immutable,
        );
        wants(registry.delete(&acme, "gt-s"), ErrorCode::Immutable);
        // Another tenant is not told that it is seeded.
        wants(
            registry.update(&beta, &def("gt-s", "beta")),
            ErrorCode::NotFound,
        );
        wants(registry.delete(&beta, "gt-s"), ErrorCode::NotFound);

        wants(registry.add_static(&seeded), ErrorCode::Conflict);
        wants(
            registry.add_static(&def("bad id", "acme")),
            ErrorCode::Invalid,
        );
    });
}

#[test]
fn a_seeded_target_does_not_hide_another_tenants() {
    each_registry(|registry| {
        let (acme, beta) = (tenant("acme"), tenant("beta"));
        registry.create(&beta, &def("gt", "beta")).unwrap();
        registry.add_static(&def("gt", "acme")).unwrap();
        for (scope, owner) in [(&acme, "acme"), (&beta, "beta")] {
            let read = registry.get(scope, "gt").unwrap().unwrap();
            assert_eq!(read.tenant_id, owner);
            assert_eq!(registry.list(scope).unwrap(), [read]);
        }
    });
}

#[test]
fn listing_merges_and_sorts() {
    each_registry(|registry| {
        let scope = tenant("acme");
        for id in ["gt-c", "gt-a"] {
            registry.create(&scope, &def(id, "acme")).unwrap();
        }
        registry.add_static(&def("gt-b", "acme")).unwrap();
        registry.add_static(&def("gt-0", "")).unwrap();
        assert_eq!(
            ids(&registry.list(&scope).unwrap()),
            ["gt-a", "gt-b", "gt-c"]
        );
        assert_eq!(registry.list(&Scope::system()).unwrap().len(), 4);
    });
}

#[test]
fn an_invalid_scope_gets_nothing() {
    each_registry(|registry| {
        registry.create(&Scope::system(), &def("gt", "")).unwrap();
        wants(registry.get(&BROKEN, "gt"), ErrorCode::Forbidden);
        wants(registry.list(&BROKEN), ErrorCode::Forbidden);
        wants(
            registry.create(&BROKEN, &def("gt-2", "")),
            ErrorCode::Forbidden,
        );
        wants(
            registry.update(&BROKEN, &def("gt", "")),
            ErrorCode::Forbidden,
        );
        wants(registry.delete(&BROKEN, "gt"), ErrorCode::Forbidden);
    });
}

#[test]
fn a_closed_registry_does_nothing() {
    let memory = InMemoryRegistry::default();
    memory.close();
    let durable = ControlPlaneRegistry::new(bootstrap::new(Config::default()));
    durable.close();
    for registry in [&memory as &dyn Registry, &durable] {
        let scope = tenant("acme");
        wants(registry.get(&scope, "gt"), ErrorCode::Closed);
        wants(registry.list(&scope), ErrorCode::Closed);
        wants(
            registry.create(&scope, &def("gt", "acme")),
            ErrorCode::Closed,
        );
        wants(
            registry.update(&scope, &def("gt", "acme")),
            ErrorCode::Closed,
        );
        wants(registry.delete(&scope, "gt"), ErrorCode::Closed);
    }
}

#[test]
fn a_full_registry_refuses_more() {
    let memory = InMemoryRegistry::new();
    let durable = ControlPlaneRegistry::new(bootstrap::new(Config::default()));
    let scope = tenant("acme");
    for index in 0..MAX_GRAPHICAL_TARGETS {
        memory
            .create(&scope, &def(&index.to_string(), "acme"))
            .unwrap();
    }
    wants(
        memory.create(&scope, &def("more", "acme")),
        ErrorCode::Conflict,
    );
    memory.update(&scope, &def("0", "acme")).unwrap();
    memory.delete(&scope, "0").unwrap();
    memory.create(&scope, &def("more", "acme")).unwrap();
    // The durable one's limit is the store's; see `tests_failures`.
    durable.create(&scope, &def("one", "acme")).unwrap();
}

#[test]
fn runtime_targets_survive_a_restart_and_seeded_ones_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cp.db");
    let config = Config::sqlite(path.to_str().unwrap());
    let scope = tenant("acme");
    let mut target = def("gt-1", "acme");
    target.config = object(json!({"vm_name": "vm-1"}));

    let engine = bootstrap::new(config.clone());
    engine.migrate().unwrap();
    let first = ControlPlaneRegistry::new(engine.clone());
    let created = first.create(&scope, &target).unwrap();
    first.add_static(&def("gt-static", "acme")).unwrap();
    engine.close().unwrap();

    let second = ControlPlaneRegistry::new(bootstrap::new(config));
    assert_eq!(second.get(&scope, "gt-1").unwrap(), Some(created));
    assert_eq!(second.get(&scope, "gt-static").unwrap(), None);
}

proptest::proptest! {
    /// What is stored is an endpoint a client could send back.
    #[test]
    fn a_stored_endpoint_reads_back(ip: std::net::Ipv6Addr, port in 1u16..) {
        for protocol in ["rfb", "litevirt"] {
            let mut target = rfb("t");
            protocol.clone_into(&mut target.protocol);
            target.endpoint = Some(format!("[{ip}]:{port}"));
            target.validate().unwrap();
            let stored = target.endpoint.clone();
            target.validate().unwrap();
            proptest::prop_assert_eq!(&target.endpoint, &stored);
            let read = parse_rfb_endpoint(stored.as_deref()).unwrap();
            proptest::prop_assert_eq!(&read, &(ip.to_string(), port));
            proptest::prop_assert_eq!(parse_litevirt_endpoint(stored.as_deref()).unwrap(), read);
        }
    }
}
