// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the vectors captured from the Python config schema.

#![cfg(test)]

use std::sync::Arc;

use provide_uterm::hub::ManualClock;
use provide_uterm::serverconfig::{
    config_from_mapping, is_loopback_host, require_secure_url, AuditConfig, AuthConfig,
    ConfigError, ConfigValue, ConnectionProfile, ConnectorTypes, ControlPlaneConfig,
    FileProfileStore, GatewayConfig, GovernanceConfig, GraphicalTargetConfig, LoadOptions, Loc,
    PamConfig, ProfileStoreConfig, RecordingConfig, SecurityConfig, ServerBindConfig,
    SessionDefinition, SessionPersistenceConfig, Table, TunnelConfig, UiConfig, UtermServerConfig,
    WebhooksConfig, BUILTIN_CONNECTOR_TYPES,
};
use serde_json::{json, Map, Value};

fn golden(name: &str) -> Value {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{dir}/{name}_golden.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn cases<'a>(golden: &'a Value, key: &str) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert!(!cases.is_empty(), "{key}");
    cases
}

/// Numbers by value, so that `300` and `300.0` agree, and no `created_at`,
/// which the corpus leaves out.
fn comparable(value: &Value) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64().unwrap().to_string()),
        Value::Array(items) => items.iter().map(comparable).collect(),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().filter(|k| *k != "created_at").collect();
            keys.sort();
            let entries = keys.into_iter().map(|k| (k.clone(), comparable(&map[k])));
            Value::Object(entries.collect::<Map<_, _>>())
        }
        other => other.clone(),
    }
}

fn errors(error: &ConfigError) -> Value {
    let details = error.details().iter().map(|detail| {
        let loc = detail.loc.iter().map(|step| match step {
            Loc::Key(key) => json!(key),
            Loc::Index(index) => json!(index),
        });
        let loc: Vec<Value> = loc.collect();
        json!({"type": detail.kind.as_str(), "loc": loc, "msg": detail.message})
    });
    details.collect()
}

fn read(model: &str, kwargs: &Value) -> Result<Value, ConfigError> {
    let value = ConfigValue::from(kwargs);
    let dumped = match model {
        "AuditConfig" => AuditConfig::from_value(&value)?.to_value(),
        "AuthConfig" => AuthConfig::from_value(&value)?.to_value(),
        "ControlPlaneConfig" => ControlPlaneConfig::from_value(&value)?.to_value(),
        "GatewayConfig" => GatewayConfig::from_value(&value)?.to_value(),
        "GovernanceConfig" => GovernanceConfig::from_value(&value)?.to_value(),
        "GraphicalTargetConfig" => GraphicalTargetConfig::from_value(&value)?.to_value(),
        "PamConfig" => PamConfig::from_value(&value)?.to_value(),
        "ProfileStoreConfig" => ProfileStoreConfig::from_value(&value)?.to_value(),
        "RecordingConfig" => RecordingConfig::from_value(&value)?.to_value(),
        "SecurityConfig" => SecurityConfig::from_value(&value)?.to_value(),
        "ServerBindConfig" => ServerBindConfig::from_value(&value)?.to_value(),
        "SessionPersistenceConfig" => SessionPersistenceConfig::from_value(&value)?.to_value(),
        "TunnelConfig" => TunnelConfig::from_value(&value)?.to_value(),
        "UiConfig" => UiConfig::from_value(&value)?.to_value(),
        "UtermServerConfig" => UtermServerConfig::from_value(&value)?.to_value(),
        "WebhooksConfig" => WebhooksConfig::from_value(&value)?.to_value(),
        other => panic!("unknown model {other}"),
    };
    Ok(dumped.to_json().unwrap())
}

fn check(case: &Value, got: Result<Value, ConfigError>) {
    let name = &case["name"];
    match (case.get("accepted"), got) {
        (Some(want), Ok(got)) => assert_eq!(comparable(&got), comparable(want), "{name}"),
        (None, Err(got)) => assert_eq!(errors(&got), case["errors"], "{name}"),
        (_, got) => panic!("{name}: {got:?}"),
    }
}

#[test]
fn schema_cases() {
    let golden = golden("configschema");
    for case in cases(&golden, "cases") {
        check(case, read(case["model"].as_str().unwrap(), &case["kwargs"]));
    }
    for case in cases(&golden, "top_level_cases") {
        check(case, read("UtermServerConfig", &case["kwargs"]));
    }
}

/// The least a table needs.
fn smallest(model: &str) -> Value {
    if model != "GatewayConfig" {
        return json!({});
    }
    let golden = golden("gatewaypass");
    json!({"id": "office", "public_key": golden["keys"]["office"]["public_pem"]})
}

/// The same settings, in the same order, in every table.
#[test]
fn schema_fields() {
    let golden = golden("configschema");
    let mut specs = golden["specs"].as_object().unwrap().clone();
    specs.insert(
        "UtermServerConfig".to_owned(),
        golden["top_level_spec"].clone(),
    );
    for (model, spec) in &specs {
        let dumped = if model == "SessionDefinition" {
            let value = ConfigValue::from(&json!({"session_id": "s"}));
            let session = SessionDefinition::from_value(&value, &ConnectorTypes::default());
            session.unwrap().to_value().to_json().unwrap()
        } else {
            read(model, &smallest(model)).unwrap()
        };
        let got: Vec<&String> = dumped.as_object().unwrap().keys().collect();
        let mut want: Vec<&String> = spec.as_object().unwrap().keys().collect();
        want.sort();
        let mut sorted = got.clone();
        sorted.sort();
        assert_eq!(sorted, want, "{model}");
    }
}

#[test]
fn session_definitions() {
    let golden = golden("sessiondef");
    let types = golden["builtin_connector_types"].as_array().unwrap();
    let mut types: Vec<&str> = types.iter().map(|t| t.as_str().unwrap()).collect();
    types.sort_unstable();
    assert_eq!(types, BUILTIN_CONNECTOR_TYPES);
    let run = |case: &Value, known: &ConnectorTypes| {
        let session = SessionDefinition::from_value(&(&case["kwargs"]).into(), known);
        check(case, session.map(|s| s.to_value().to_json().unwrap()));
    };
    for case in cases(&golden, "cases") {
        run(case, &ConnectorTypes::default());
    }
    let known = ["recorded-fake", "aaa-recorded"].into_iter().collect();
    for case in cases(&golden, "registered_cases") {
        run(case, &known);
    }
}

fn table(value: &Value) -> Table {
    let ConfigValue::Table(table) = ConfigValue::from(value) else {
        panic!("not a table: {value}");
    };
    table
}

/// The corpus spells dates as text; these are the documents that had one.
fn document(case: &Value) -> Table {
    let mut document = table(&case["document"]);
    if case["name"].as_str().unwrap().contains("is a ") {
        let text = case["document"]["auth"].as_str().unwrap().replace(' ', "T");
        let value = ConfigValue::Datetime(text.parse().unwrap());
        document.insert("auth".to_owned(), value);
    }
    document
}

#[test]
fn documents() {
    let golden = golden("configloader");
    for case in cases(&golden, "mappings") {
        let name = &case["name"];
        let got = config_from_mapping(&document(case), &LoadOptions::default());
        match (case["kind"].as_str().unwrap(), got) {
            ("accepted", Ok(got)) => {
                let sessions = got.to_value().to_json().unwrap()["sessions"].clone();
                assert_eq!(
                    comparable(&sessions),
                    comparable(&case["sessions"]),
                    "{name}"
                );
            }
            ("structural", Err(got @ ConfigError::NotATable { .. })) => {
                assert_eq!(got.message(), case["message"], "{name}");
            }
            ("schema", Err(ConfigError::Invalid(_))) => {}
            (_, got) => panic!("{name}: {got:?}"),
        }
    }
}

/// A value of the wrong type is refused, unless it spells one of the right one.
#[test]
fn field_values() {
    let golden = golden("configloader");
    let cases = cases(&golden, "field_values");
    assert_eq!(cases.len(), 321);
    let mut differ = Vec::new();
    for case in cases {
        let (section, field) = (case["section"].as_str().unwrap(), &case["field"]);
        let field = field.as_str().unwrap();
        let mut fields = json!({field: case["value"]});
        if section == "sessions" && field != "session_id" {
            fields["session_id"] = json!("s1");
        }
        let fields = if section == "sessions" {
            json!([fields])
        } else {
            fields
        };
        let read = config_from_mapping(&table(&json!({section: fields})), &LoadOptions::default());
        let got = read.ok().map(|config| {
            let config = config.to_value().to_json().unwrap();
            let section = &config[section];
            section.get(0).unwrap_or(section)[field].clone()
        });
        let is_right = match &got {
            Some(got) => {
                case["accepted"] == true && comparable(got) == comparable(&case["becomes"])
            }
            None => case["accepted"] == false,
        };
        if !is_right {
            differ.push(format!("{case} becomes {got:?}"));
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

#[test]
fn defaults() {
    let golden = golden("serverdefaults");
    let got = UtermServerConfig::default().to_value().to_json().unwrap();
    assert_eq!(comparable(&got), comparable(&golden["config"]));
}

/// The first message, without Pydantic's prefix.
fn refusal(result: Result<Value, ConfigError>) -> Value {
    result.err().map_or(Value::Null, |error| {
        let message = error.message();
        json!(message.strip_prefix("Value error, ").unwrap_or(&message))
    })
}

#[test]
fn validators() {
    let golden = golden("serverconfig");
    for case in cases(&golden, "auth") {
        assert_eq!(
            refusal(read("AuthConfig", &case["kwargs"])),
            case["error"],
            "{case}"
        );
    }
    for case in cases(&golden, "pam_owner") {
        assert_eq!(
            refusal(read("PamConfig", &case["kwargs"])),
            case["error"],
            "{case}"
        );
    }
    for case in cases(&golden, "models") {
        let model = case["model"].as_str().unwrap();
        assert_eq!(
            refusal(read(model, &case["kwargs"])),
            case["error"],
            "{case}"
        );
    }
    for case in cases(&golden, "urls") {
        let got = require_secure_url(case["url"].as_str(), "auth.webhook_idp_url").err();
        let got = got.map(|error| error.message.replace("Value error, ", ""));
        assert_eq!(json!(got), case["error"], "{case}");
    }
    for case in cases(&golden, "paths") {
        let (field, default) = match case["fallback"].as_str().unwrap() {
            "/_terminal" => ("assets_path", "/_terminal"),
            _ => ("app_path", "/app"),
        };
        let got = read("UiConfig", &json!({field: case["value"]})).unwrap();
        // The settings fall back to their own defaults, not to the corpus's.
        let fell_back = case["value"] == "";
        let want = if fell_back {
            default
        } else {
            case["cleaned"].as_str().unwrap()
        };
        let reloaded = read("UiConfig", &json!({field: got[field]})).unwrap();
        assert_eq!(reloaded[field], got[field], "{case}");
        assert_eq!(got[field], want, "{case}");
    }
    for host in cases(&golden, "loopback_hosts") {
        assert!(is_loopback_host(host.as_str().unwrap()), "{host}");
    }
}

#[test]
fn profile_store() {
    let golden = golden("profiles");
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(golden["updated_at"].as_f64().unwrap()));
    let path = dir.path().join("profiles.json");
    let write = || std::fs::write(&path, golden["profiles"].to_string()).unwrap();
    let store = FileProfileStore::new(dir.path(), clock);
    write();
    for case in cases(&golden, "listings") {
        let listed = store.list_profiles(case["owner"].as_str()).unwrap();
        let ids: Vec<String> = listed.into_iter().map(|p| p.profile_id).collect();
        assert_eq!(json!(ids), case["visible"], "{case}");
    }
    for case in cases(&golden, "updates") {
        write();
        let updated = store
            .update_profile("p1", &table(&case["updates"]))
            .unwrap();
        let json = |p: &ConnectionProfile| comparable(&p.to_value().to_json().unwrap());
        let got = json(&updated.unwrap());
        assert_eq!(got, comparable(&case["result"]), "{case}");
        assert_eq!(
            json(&store.get_profile("p1").unwrap().unwrap()),
            got,
            "{case}"
        );
    }
}
