// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the corpus the TypeScript port records from Python. Inline because
//! it needs the invalid scopes and the unredacted wire form, neither of which
//! is public.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use jiff::Timestamp;
use serde_json::{json, Map, Value};

use super::tests::{tenant, BROKEN};
use super::*;
use crate::controlplane::{bootstrap, Config};

const START: Timestamp = Timestamp::constant(1_767_323_045, 0); // 2026-01-02T03:04:05Z

fn golden(section: &str) -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/graphicaltargets_golden.json"
    );
    let text = std::fs::read_to_string(path).unwrap();
    let mut corpus: Value = serde_json::from_str(&text).unwrap();
    corpus.get_mut(section).unwrap().take()
}

fn cases(section: &str, count: usize) -> Vec<Value> {
    let cases = golden(section).as_array().unwrap().clone();
    assert_eq!(cases.len(), count, "{section}");
    cases
}

fn code(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::AlreadyExists => "ALREADY_EXISTS",
        ErrorCode::NotFound => "NOT_FOUND",
        ErrorCode::Immutable => "IMMUTABLE",
        ErrorCode::Forbidden => "FORBIDDEN",
        ErrorCode::Conflict => "CONFLICT",
        ErrorCode::Invalid => "INVALID",
        ErrorCode::Closed => "CLOSED",
        ErrorCode::Backend => "BACKEND",
    }
}

/// Checks `got` against a case holding either `key` or an error and message.
#[track_caller]
fn check(case: &Value, key: &str, got: Result<Value, GraphicalError>) {
    match got {
        Ok(value) => assert_eq!(Some(&value), case.get(key), "{case}"),
        Err(error) => {
            assert_eq!(case["error"], code(error.code), "{case}");
            assert_eq!(case["message"], error.message, "{case}");
        }
    }
}

/// The definition with the case's `fields` set, created at [`START`].
fn definition(case: &Value) -> Definition {
    let mut target = Definition {
        created_at: START,
        ..Definition::default()
    };
    for (key, value) in case["fields"].as_object().unwrap() {
        let text = || value.as_str().unwrap().to_owned();
        let optional = || value.as_str().map(str::to_owned);
        match key.as_str() {
            "target_id" => target.target_id = text(),
            "tenant_id" => target.tenant_id = text(),
            "display_name" => target.display_name = text(),
            "protocol" => target.protocol = text(),
            "endpoint" => target.endpoint = optional(),
            "secret" => target.secret = optional(),
            "width" => target.width = value.as_i64().unwrap(),
            "height" => target.height = value.as_i64().unwrap(),
            "is_system" => target.is_system = value.as_bool().unwrap(),
            "is_static" => target.is_static = value.as_bool().unwrap(),
            "ca_secret_ref" => target.ca_secret_ref = optional(),
            "client_cert_secret_ref" => target.client_cert_secret_ref = optional(),
            "client_key_secret_ref" => target.client_key_secret_ref = optional(),
            "config" => target.config = value.as_object().unwrap().clone(),
            "created_by" => target.created_by = optional(),
            "updated_by" => target.updated_by = optional(),
            "updated_at" => target.updated_at = Some(text().parse().unwrap()),
            other => panic!("unknown field {other}"),
        }
    }
    target
}

fn wire(target: &Definition) -> Value {
    Value::Object(target.to_wire())
}

#[test]
fn endpoints() {
    type Parse = fn(Option<&str>) -> Result<(String, u16), GraphicalError>;
    let parsers: [(&str, usize, Parse); 2] = [
        ("rfb", 71, parse_rfb_endpoint),
        ("litevirt", 22, parse_litevirt_endpoint),
    ];
    for (section, count, parse) in parsers {
        for case in cases(section, count) {
            let got = parse(case["endpoint"].as_str());
            check(&case, "value", got.map(|(host, port)| json!([host, port])));
        }
    }
}

#[test]
fn definitions() {
    for case in cases("definitions", 48) {
        let mut target = definition(&case);
        let got = target.validate().map(|()| wire(&target));
        if got.is_ok() {
            assert_eq!(case["protocol"], target.protocol, "{case}");
            assert_eq!(case["endpoint"], json!(target.endpoint), "{case}");
        }
        check(&case, "wire", got);
    }
}

#[test]
fn wire_key_order() {
    let mut seen = 0;
    for case in cases("definitions", 48) {
        if let Some(expected) = case["wire"].as_object() {
            let mut target = definition(&case);
            target.validate().unwrap();
            let keys = |map: &Map<String, Value>| map.keys().cloned().collect::<Vec<_>>();
            assert_eq!(keys(&target.to_wire()), keys(expected), "{case}");
            seen += 1;
        }
    }
    assert!(seen > 0);
}

#[test]
fn scopes() {
    for case in cases("scopes", 7) {
        let scope = Scope {
            tenant_id: case["scope_tenant"].as_str().map(str::to_owned),
            is_system: case["is_system"].as_bool().unwrap(),
        };
        assert_eq!(case["is_valid"], scope.is_valid(), "{case}");
        let owner = case["target_tenant"].as_str().unwrap_or_default();
        assert_eq!(case["permits"], scope.permits(owner), "{case}");
    }
    let wire = |scope: &Scope| json!({"tenant_id": scope.tenant_id, "is_system": scope.is_system});
    for case in cases("scope_for_tenant", 4) {
        let scope = Scope::for_tenant(case["tenant"].as_str().unwrap());
        assert_eq!(case["ok"], scope.is_some(), "{case}");
        assert_eq!(
            case["scope"],
            scope.as_ref().map_or(Value::Null, wire),
            "{case}"
        );
    }
    assert_eq!(golden("system_scope"), wire(&Scope::system()));
}

#[test]
fn constants() {
    let protocols = golden("protocols");
    for name in protocols.as_array().unwrap() {
        let name = name.as_str().unwrap();
        assert_eq!(Protocol::parse(name).unwrap().as_str(), name);
    }
    assert_eq!(protocols.as_array().unwrap().len(), 3);
    let codes = [
        ErrorCode::AlreadyExists,
        ErrorCode::NotFound,
        ErrorCode::Immutable,
        ErrorCode::Forbidden,
        ErrorCode::Conflict,
        ErrorCode::Invalid,
        ErrorCode::Closed,
        ErrorCode::Backend,
    ];
    assert_eq!(golden("error_codes"), json!(codes.map(code)));
}

#[test]
fn public_copy() {
    let target = definition(&json!({"fields": {
        "target_id": "vm1",
        "endpoint": "vm.example:5900",
        "secret": "hunter2", // pragma: allowlist secret
        "ca_secret_ref": "env:CA", // pragma: allowlist secret
        "client_cert_secret_ref": "env:CERT", // pragma: allowlist secret
        "client_key_secret_ref": "env:KEY", // pragma: allowlist secret
        "config": {"vm_name": "guest-1"},
    }}));
    let public = target.public_copy();
    assert_eq!(
        golden("public_copy")["value"],
        Value::Object(public.to_wire())
    );
}

/// Runs one scenario step.
fn step(registry: &dyn Registry, close: &dyn Fn(), case: &Value) {
    let scope = match case["scope"].as_str() {
        Some("system") => Scope::system(),
        // Seeding and closing take none.
        Some("broken") | None => BROKEN,
        Some(name) => tenant(name),
    };
    let id = case["target_id"].as_str().unwrap_or_default();
    let op = case["op"].as_str().unwrap();
    let got = match op {
        "create" => registry.create(&scope, &definition(case)).map(|t| wire(&t)),
        "update" => registry.update(&scope, &definition(case)).map(|t| wire(&t)),
        "add_static" => registry.add_static(&definition(case)).map(|()| Value::Null),
        "delete" => registry.delete(&scope, id).map(|()| Value::Null),
        "get" => registry
            .get(&scope, id)
            .map(|target| target.as_ref().map_or(Value::Null, wire)),
        "list" => registry
            .list(&scope)
            .map(|targets| targets.iter().map(wire).collect()),
        "close" => {
            close();
            return;
        }
        other => panic!("unknown op {other}"),
    };
    check(case, "value", got);
}

#[test]
fn scenarios() {
    // A clock that has moved on a second at each reading.
    let clock = || {
        let ticks = Arc::new(AtomicI64::new(START.as_second()));
        move || Timestamp::from_second(ticks.fetch_add(1, Ordering::Relaxed) + 1).unwrap()
    };
    for scenario in cases("scenarios", 22) {
        let steps = scenario["steps"].as_array().unwrap();
        let memory = InMemoryRegistry::with_clock(clock());
        for case in steps {
            step(&memory, &|| memory.close(), case);
        }
        for config in [Config::default(), Config::sqlite(":memory:")] {
            let engine = bootstrap::new(config);
            engine.migrate().unwrap();
            let durable = ControlPlaneRegistry::with_clock(engine, clock());
            for case in steps {
                step(&durable, &|| durable.close(), case);
            }
        }
    }
}

/// What a tenant is told of a seeded target: that its own cannot be changed,
/// and nothing about those of others.
#[test]
fn seeded_targets_are_hidden_from_other_tenants() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_identity_golden.json"
    );
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cases = corpus["graphical_static_targets"].as_array().unwrap();
    assert_eq!(cases.len(), 6);
    let target = |id: &str, tenant: &str| Definition {
        target_id: id.to_owned(),
        tenant_id: tenant.to_owned(),
        display_name: "console".to_owned(),
        protocol: "memory".to_owned(),
        ..Definition::default()
    };
    let registry = InMemoryRegistry::new();
    for (id, tenant) in [("acme-seed", "acme"), ("globex-seed", "globex")] {
        registry.add_static(&target(id, tenant)).unwrap();
    }
    for case in cases {
        let tenant = case["tenant"].as_str().unwrap();
        let id = case["target_id"].as_str().unwrap();
        let scope = Scope::for_tenant(tenant).unwrap();
        let error = match case["call"].as_str().unwrap() {
            "update" => registry.update(&scope, &target(id, tenant)).unwrap_err(),
            "delete" => registry.delete(&scope, id).unwrap_err(),
            other => panic!("no call {other}"),
        };
        assert_eq!(error.message, case["error"]["message"], "{case}");
        // The numbers of `GraphicalTargetErrorCode`.
        let number = match error.code {
            ErrorCode::NotFound => 2,
            ErrorCode::Immutable => 3,
            other => panic!("{case}: {other:?}"),
        };
        assert_eq!(case["error"]["code"], number, "{case}");
    }
}
