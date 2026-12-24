// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `extractor_test.go`.

use serde_json::{json, Map, Value};

use super::extractor::validate_extracted;
use super::test_support::*;
use super::*;

fn cfg(field: &str, kind: &str, regex: &str) -> Value {
    json!({"field": field, "type": kind, "regex": regex})
}

fn with(mut config: Value, key: &str, value: Value) -> Value {
    config[key] = value;
    config
}

fn raw(screen: &str, config: &Value) -> Option<Map<String, Value>> {
    extract_kv_with_validation(screen, config, false)
}

fn one(screen: &str, kind: &str, regex: &str) -> Option<Value> {
    raw(screen, &cfg("v", kind, regex)).map(|m| m["v"].clone())
}

#[test]
fn typed_fields() {
    let group = r"Player:\s*(\w+)\s*\(Level\s*(\d+)\)";
    for (screen, kind, regex, want) in [
        (
            "Player: TestUser\nScore: 1000",
            "string",
            r"Player:\s*(\w+)",
            json!("TestUser"),
        ),
        (
            "Score: 1000\nLevel: 5",
            "int",
            r"Score:\s*(\d+)",
            json!(1000),
        ),
        (
            "Credits: 1,234,567",
            "int",
            r"Credits:\s*([\d,]+)",
            json!(1_234_567),
        ),
        (
            "Temp: 98.6 degrees",
            "float",
            r"Temp:\s*([\d.]+)",
            json!(98.6),
        ),
        (
            "Value: 1,234.56",
            "float",
            r"Value:\s*([\d,.]+)",
            json!(1234.56),
        ),
        (
            "Value: test123",
            "unknown",
            r"Value:\s*(\w+)",
            json!("test123"),
        ),
        ("Sector 1\nSector 42", "int", r"Sector\s+(\d+)", json!(42)),
        ("Score: 1000", "int", r"\d+", json!(1000)),
        ("Hello World", "string", "Hello", json!("Hello")),
        (
            "Player: TestUser (Level 5)",
            "string",
            group,
            json!("TestUser"),
        ),
        ("xyz", "string", r"xyz(\d+)?", json!("xyz")),
        (
            "PLAYER: TestUser",
            "string",
            r"player:\s*(\w+)",
            json!("TestUser"),
        ),
    ] {
        assert_eq!(one(screen, kind, regex), Some(want), "{screen:?} {regex}");
    }
}

#[test]
fn bool_variants() {
    let flag = |v: &str| one(&format!("Flag: {v}"), "bool", r"Flag:\s*(\w+)");
    for v in "true True TRUE yes Yes y Y 1 on ON".split(' ') {
        assert_eq!(flag(v), Some(json!(true)), "{v}");
    }
    for v in "false False FALSE no No n N 0 off OFF".split(' ') {
        assert_eq!(flag(v), Some(json!(false)), "{v}");
    }
    assert_eq!(flag("maybe"), None);
}

#[test]
fn failures_and_invalid_configs() {
    assert_eq!(one("Score: abc", "int", r"Score:\s*(\w+)"), None);
    assert_eq!(one("Temp: abc", "float", r"Temp:\s*(\w+)"), None);
    assert_eq!(one("Temp: inf", "float", r"Temp:\s*(\w+)"), None);
    assert_eq!(one("Player: TestUser", "int", r"Score:\s*(\d+)"), None);
    for config in [
        json!(null),
        json!({}),
        json!({"regex": r"Score:\s*(\d+)"}),
        json!(42),
        json!([
            {"field": "", "regex": r"Score:\s*(\d+)", "type": "int"},
            {"field": "score", "regex": "", "type": "int"},
        ]),
        cfg("score", "int", "[bad"),
    ] {
        assert_eq!(raw("Score: 100", &config), None, "{config}");
    }
    let mixed = json!(["junk", cfg("score", "int", r"Score:\s*(\d+)")]);
    assert_eq!(raw("Score: 100", &mixed).unwrap()["score"], 100);
}

#[test]
fn multiple_and_partial_fields() {
    let screen = "\nPlayer: TestUser\nScore: 1000\nLevel: 5\n";
    let configs = json!([
        cfg("player", "string", r"Player:\s*(\w+)"),
        cfg("score", "int", r"Score:\s*(\d+)"),
        cfg("level", "int", r"Level:\s*(\d+)"),
    ]);
    let got = Value::Object(raw(screen, &configs).unwrap());
    assert_eq!(
        got,
        json!({"player": "TestUser", "score": 1000, "level": 5})
    );
    let partial = raw("Player: TestUser\nScore: 1000", &configs).unwrap();
    assert!(partial.contains_key("player") && !partial.contains_key("level"));
}

fn validation(screen: &str, config: &Value) -> (bool, Vec<String>) {
    let result = extract_kv(screen, config).expect("extracted");
    verdict(&result["_validation"])
}

fn verdict(v: &Value) -> (bool, Vec<String>) {
    let errors = v["errors"].as_array().unwrap();
    let errors = errors.iter().map(|e| e.as_str().unwrap().to_owned());
    (v["valid"].as_bool().unwrap(), errors.collect())
}

fn score(regex: &str, rules: Value) -> Value {
    with(cfg("score", "int", regex), "validate", rules)
}

#[test]
fn validation_min_max() {
    let ok = score(r"Score:\s*(\d+)", json!({"min": 0, "max": 2000}));
    assert_eq!(validation("Score: 1000", &ok), (true, vec![]));
    let min = score(r"Score:\s*(-?\d+)", json!({"min": 0}));
    let errors = validation("Score: -10", &min).1;
    assert_eq!(errors, ["score: value -10 below min 0"]);
    let max = score(r"Score:\s*(\d+)", json!({"max": 2000}));
    let errors = validation("Score: 5000", &max).1;
    assert_eq!(errors, ["score: value 5000 exceeds max 2000"]);
    let level = with(
        cfg("level", "int", r"Level:\s*(\d+)"),
        "validate",
        json!({"min": 1, "max": 100}),
    );
    assert!(!validation("Score: 1000\nLevel: 150", &json!([ok, level])).0);
}

#[test]
fn validation_required() {
    let required = with(
        cfg("score", "int", r"Score:\s*(\d+)"),
        "required",
        json!(true),
    );
    assert_eq!(extract_kv("Player: TestUser", &required), None);
    assert!(validation("Score: 1000", &required).0);
    let level = with(
        cfg("level", "int", r"Level:\s*(\d+)"),
        "required",
        json!(true),
    );
    let configs = json!([cfg("score", "int", r"Score:\s*(\d+)"), level]);
    let errors = validation("Score: 100", &configs).1;
    assert_eq!(errors, ["level: required but not found"]);
}

#[test]
fn validation_pattern_and_allowed_values() {
    let name = |pattern: &str| {
        let base = cfg("name", "string", r"Name:\s*(\S+)");
        with(base, "validate", json!({"pattern": pattern}))
    };
    let letters = name("^[A-Za-z]+$");
    assert_eq!(
        validation("Name: Test123", &letters).1,
        ["name: value 'Test123' does not match pattern ^[A-Za-z]+$"]
    );
    assert!(validation("Name: Alice", &letters).0);
    assert!(!validation("Name: Alice", &name("[bad")).0);
    // re.match semantics: the pattern must match at position 0.
    assert!(!validation("Name: Alice", &name("lice")).0);

    let mode = |allowed: Value| {
        let base = cfg("mode", "string", r"Mode:\s*(\w+)");
        with(base, "validate", json!({"allowed_values": allowed}))
    };
    let list = mode(json!(["Normal", "Test", "Production"]));
    assert_eq!(
        validation("Mode: Debug", &list).1,
        ["mode: value 'Debug' not in allowed values ['Normal', 'Test', 'Production']"]
    );
    assert!(validation("Mode: Normal", &list).0);
    assert!(!validation("Mode: Normal", &mode(json!("Normal"))).0);
}

fn check(extracted: Value, config: Value) -> (bool, Vec<String>) {
    let (extracted, config) = (obj(extracted), obj(config));
    verdict(&validate_extracted(&extracted, &[&config]))
}

#[test]
fn validation_internals() {
    assert!(check(json!({"score": 100}), json!({"field": 42})).0);
    for (value, kind, want) in [
        (json!("not_a_float"), "float", "v: expected float, got str"),
        (json!(42), "string", "v: expected string, got int"),
        (json!("not_an_int"), "int", "v: expected int, got str"),
    ] {
        let errors = check(json!({ "v": value }), json!({"field": "v", "type": kind})).1;
        assert_eq!(errors, [want]);
    }
    let bounds = json!({"field": "t", "type": "float", "validate": {"min": 0.0, "max": 100.0}});
    let errors = check(json!({"t": 200.0}), bounds.clone()).1;
    assert_eq!(errors, ["t: value 200.0 exceeds max 100.0"]);
    let errors = check(json!({"t": -5.0}), bounds).1;
    assert_eq!(errors, ["t: value -5.0 below min 0.0"]);
    let absent = json!({"field": "s", "type": "int", "required": false, "validate": {"min": 0}});
    assert!(check(json!({}), absent).0);
    assert!(check(json!({"f": true}), json!({"field": "f", "type": "bool"})).0);
    let strings = json!({"field": "n", "type": "int", "validate": {"min": "x", "max": "y"}});
    assert!(check(json!({"n": 5}), strings).0);
}
