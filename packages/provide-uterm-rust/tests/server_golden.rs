// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server core against what the Python reference was recorded to do.

#![cfg(test)]

mod server_support;

use provide_uterm::server::{encode_message, security_posture, QueryParams};
use provide_uterm::serverconfig::{ConfigValue, SecurityMode, UtermServerConfig};
use serde_json::{json, Value};
use server_support::{config, golden, object, TestServer};

/// The recording also has an environment the config's type refuses. Anything
/// but `production` means the same here.
fn supported(value: &Value) -> Value {
    if value == "development" {
        json!("dev")
    } else {
        value.clone()
    }
}

/// `overrides` spells `section.field` as `section__field`.
fn config_with(overrides: &Value) -> UtermServerConfig {
    // A section read on its own would default to `jwt`, and a webhook provider
    // needs a secret and an audit chain a file, which the report leaves out.
    let auth = json!({"mode": "dev_token", "webhook_idp_secret": "x"}); // pragma: allowlist secret
    let mut document = object(json!({"auth": auth, "audit": {"chain_file": "/nowhere"}}));
    for (name, value) in overrides.as_object().unwrap() {
        let value = &supported(value);
        match name.split_once("__") {
            Some((section, field)) => {
                let section = document.entry(section).or_insert_with(|| json!({}));
                section[field] = value.clone();
            }
            None => {
                document.insert(name.clone(), value.clone());
            }
        }
    }
    UtermServerConfig::from_value(&ConfigValue::from(&Value::Object(document))).unwrap()
}

#[test]
fn security_postures() {
    let golden = golden("posture");
    let cases = golden["postures"].as_array().unwrap();
    for case in cases {
        let config = config_with(&case["overrides"]);
        // The recording's configs never went through startup, so the mode they
        // hold is the declared one.
        let report = security_posture(&config, &config.auth.mode);
        let mut expected = case["result"].clone();
        expected["environment"] = supported(&expected["environment"]);
        assert_eq!(Value::Object(report), expected, "{}", case["name"]);
    }
    assert_eq!(cases.len(), 28);
}

fn query_items(query: &QueryParams) -> Value {
    query
        .check()
        .err()
        .map_or(json!([]), |error| error.body()["detail"].clone())
}

/// The recorded error, with the location the recording left out.
fn expected(case: &Value) -> Value {
    let error = case["error"].as_object().unwrap();
    let mut item = json!({"type": error["type"], "loc": ["query", "n"], "msg": error["msg"],
        "input": error["input"]});
    if let Some(ctx) = error.get("ctx") {
        item["ctx"] = ctx.clone();
    }
    json!([item])
}

#[test]
fn query_parameters() {
    let golden = golden("query_params");
    let mut replayed = 0;
    for (name, min, max) in [("int_1_500", 1, Some(500)), ("int_ge_0", 0, None)] {
        for case in golden[name].as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            let encoded: String = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("n", input)
                .finish();
            let mut query = QueryParams::parse(&encoded);
            let value = query.int("n", -7, min, max);
            if case.get("error").is_some() {
                assert_eq!(query_items(&query), expected(case), "{name} {input:?}");
            } else {
                assert_eq!(query_items(&query), json!([]), "{name} {input:?}");
                // Beyond an i64 the nearest one stands in.
                let recorded = case["value"].as_i64().unwrap_or(i64::MAX);
                assert_eq!(value, recorded, "{name} {input:?}");
            }
            replayed += 1;
        }
    }
    for case in golden["str_max_100"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        let encoded: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("n", input)
            .finish();
        let mut query = QueryParams::parse(&encoded);
        let value = query.text("n", 100);
        if case.get("error").is_some() {
            assert_eq!(query_items(&query), expected(case), "{input:?}");
        } else {
            assert_eq!(value.as_deref(), case["value"].as_str());
        }
        replayed += 1;
    }
    assert_eq!(replayed, 94);
}

#[test]
fn encoded_messages() {
    let golden = golden("wssend");
    let frames = golden["frames"].as_array().unwrap();
    for frame in frames {
        let payload = object(frame["payload"].clone());
        assert_eq!(encode_message(&payload), frame["wire"], "{}", frame["name"]);
    }
    assert_eq!(frames.len(), 20);
}

#[tokio::test]
async fn security_headers_on_every_answer() {
    let mut asked = 0;
    for case in golden("securityheaders")["resolved"].as_array().unwrap() {
        let mode = match case["mode"].as_str() {
            Some("strict") => SecurityMode::Strict,
            Some("dev") => SecurityMode::Dev,
            // The config's type has no other mode.
            _ => continue,
        };
        if case["overrides"] != json!({}) {
            continue;
        }
        let mut config = config();
        config.security.mode = mode;
        let server = TestServer::start(config).await;
        for (path, status) in [("/healthz", 200), ("/nowhere", 404)] {
            let reply = server.get(path, "").await;
            assert_eq!(reply.status, status);
            for header in case["headers"].as_array().unwrap() {
                let name = header[0].as_str().unwrap().to_lowercase();
                assert_eq!(reply.header(&name), header[1].as_str(), "{path} {name}");
            }
        }
        server.stop().await;
        asked += 1;
    }
    assert_eq!(asked, 2);
}

fn mask(value: &mut Value, recorded: &Value) {
    match (value, recorded) {
        (value, Value::String(mark)) if mark == "<volatile>" => *value = recorded.clone(),
        (Value::Object(fields), Value::Object(recorded)) => {
            for (name, value) in fields {
                mask(value, recorded.get(name).unwrap_or(&Value::Null));
            }
        }
        _ => {}
    }
}

/// The recorded probes whose routes are this module's. The others are about
/// the session routes, which replay them.
#[tokio::test]
async fn recorded_probes() {
    let server = TestServer::start(config()).await;
    let mut replayed = 0;
    for probe in golden("serverhttp")["probes"].as_array().unwrap() {
        let path = probe["path"].as_str().unwrap();
        if path.starts_with("/api/sessions") {
            continue;
        }
        let authorization = match probe["auth"].as_str().unwrap() {
            "none" => None,
            "token" => Some(format!("Bearer {}", server.tokens.admin)),
            "bad" => Some("Bearer not.a.token".to_owned()),
            other => panic!("unknown auth {other}"),
        };
        let headers: Vec<(&str, &str)> = authorization
            .iter()
            .map(|value| ("Authorization", value.as_str()))
            .collect();
        let method = probe["method"].as_str().unwrap();
        let reply = server.raw(method, path, &headers, "").await;
        let id = &probe["id"];
        assert_eq!(json!(reply.status), probe["status"], "{id}");
        for (name, value) in probe["headers"].as_object().unwrap() {
            assert_eq!(reply.header(name), value.as_str(), "{id} {name}");
        }
        let mut body = reply.json();
        mask(&mut body, &probe["body"]);
        // As text, so that the order of the keys counts too.
        assert_eq!(body.to_string(), probe["body"].to_string(), "{id}");
        replayed += 1;
    }
    assert_eq!(replayed, 8);
    server.stop().await;
}
