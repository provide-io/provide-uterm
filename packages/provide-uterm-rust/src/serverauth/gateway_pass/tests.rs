// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays `gatewaypass_golden.json`, and what it does not say.

use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};
use serde_json::{json, Map, Value};

use super::*;

const CORPUS: &str = include_str!("../../../../provide-uterm-ts/testdata/gatewaypass_golden.json");

fn corpus() -> Value {
    serde_json::from_str(CORPUS).unwrap()
}

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn rules(corpus: &Value, own: &Value) -> PassRules {
    let setting = |name: &str| match own.get(name) {
        Some(value) => value.clone(),
        None => corpus["server"][name].clone(),
    };
    let gateways = corpus["server"]["gateways"].as_array().unwrap();
    let key = |name: &Value| {
        let name = name.as_str().unwrap();
        let pem = corpus["keys"][name]["public_pem"].as_str().unwrap();
        (name.to_owned(), GatewayKey::from_pem(pem).unwrap())
    };
    PassRules {
        gateways: gateways.iter().map(key).collect(),
        audience: setting("audience").as_str().unwrap().to_owned(),
        clock_skew_s: setting("clock_skew_seconds").as_i64().unwrap(),
        started_at: setting("started_at").as_f64().unwrap(),
    }
}

fn door(act: &Value) -> Door {
    Door::from_act(act.as_str().unwrap()).unwrap()
}

/// How a row's request comes out, under the names of the corpus.
fn judged(verifier: &PassVerifier, row: &Value, allowed: bool) -> Map<String, Value> {
    let authorization: Vec<String> = serde_json::from_value(row["authorization"].clone()).unwrap();
    let request = PassRequest {
        authorization: &authorization,
        other_credentials: row["other_credentials"].as_bool().unwrap(),
        door: door(&row["act"]),
        session_id: row["session_id"].as_str(),
        now: row["now"].as_f64().unwrap(),
    };
    let outcome = match verifier.verify(&request, |_| allowed) {
        Ok(pass) => json!({"pass": {
            "gateway": pass.gateway,
            "audience": pass.audience,
            "issued_at": pass.issued_at,
            "expires_at": pass.expires_at,
            "pass_id": pass.pass_id,
            "act": pass.act.as_str(),
            "fingerprint": pass.fingerprint,
            "address": pass.address,
            "session_id": pass.session_id,
        }}),
        Err(refused) => json!({
            "refused": refused.reason.as_str(),
            "proved": refused.said.is_some(),
        }),
    };
    outcome.as_object().unwrap().clone()
}

fn assert_outcome(row: &Value, outcome: &Map<String, Value>) {
    for name in ["pass", "refused", "proved"] {
        assert_eq!(outcome.get(name), row.get(name), "{}: {name}", row["name"]);
    }
}

#[test]
fn every_pass_is_judged_as_by_the_reference() {
    let corpus = corpus();
    for row in rows(&corpus, "passes", 148) {
        let verifier = PassVerifier::new(rules(&corpus, &row["server"]));
        assert_outcome(row, &judged(&verifier, row, true));
    }
}

#[test]
fn a_pass_is_good_once() {
    let corpus = corpus();
    for history in rows(&corpus, "histories", 7) {
        let limit = usize::try_from(history["limit"].as_u64().unwrap()).unwrap();
        let verifier =
            PassVerifier::remembering(rules(&corpus, &Value::Null), UsedPasses::new(limit));
        for step in history["steps"].as_array().unwrap() {
            let outcome = judged(&verifier, step, step["allowed"].as_bool().unwrap());
            assert_outcome(step, &outcome);
            let remembered = json!(verifier.remembered());
            assert_eq!(remembered, step["remembered"], "{}", history["name"]);
        }
    }
}

#[test]
fn what_is_meant_to_be_a_pass_is_known_for_one() {
    for row in rows(&corpus(), "carries", 13) {
        let headers: Vec<String> = serde_json::from_value(row["authorization"].clone()).unwrap();
        assert_eq!(json!(carries_pass(&headers)), row["carries"], "{headers:?}");
    }
}

#[test]
fn a_server_is_named_by_its_origin() {
    for row in rows(&corpus(), "audiences", 38) {
        let origin = pass_audience(row["url"].as_str().unwrap()).ok();
        let safe = origin.as_deref().is_some_and(is_safe_origin);
        let found = json!({"url": row["url"], "audience": origin, "safe": safe});
        assert_eq!(&found, row);
    }
    let error = |url: &str| pass_audience(url).unwrap_err();
    assert_eq!(error("https://[1:2]"), AudienceError::Address);
    assert_eq!(error("https://a:0"), AudienceError::Port);
    assert_eq!(error("https://a?"), AudienceError::Url);
}

#[test]
fn a_configuration_takes_what_the_reference_takes() {
    let corpus = corpus();
    for row in rows(&corpus, "gateway_ids", 15) {
        let id = row["id"].as_str().unwrap();
        assert_eq!(json!(is_gateway_id(id)), row["valid"], "{id:?}");
    }
    for row in rows(&corpus, "public_keys", 10) {
        let key = GatewayKey::from_pem(row["pem"].as_str().unwrap());
        let error = key.err().map(|error| error.to_string());
        assert_eq!(json!(error), row["error"], "{}", row["name"]);
    }
    let found = json!({
        "scheme": PASS_SCHEME,
        "lifetime_s": PASS_LIFETIME_S,
        "max_lifetime_s": MAX_PASS_LIFETIME_S,
        "max_skew_s": MAX_PASS_SKEW_S,
        "max_ahead_s": MAX_PASS_AHEAD_S,
        "max_used": MAX_USED_PASSES,
        "max_chars": MAX_PASS_CHARS,
    });
    assert_eq!(corpus["limits"], found);
}

#[test]
fn a_gateway_makes_the_reference_s_passes() {
    let corpus = corpus();
    let office = &corpus["keys"]["office"];
    let signer = GatewaySigner::from_pem(office["private_pem"].as_str().unwrap()).unwrap();
    assert_eq!(json!(signer.public_pem().unwrap()), office["public_pem"]);
    let mut ids = Vec::new();
    for row in rows(&corpus, "made", 3) {
        let claims = &row["claims"];
        let text = |name: &str| claims[name].as_str().unwrap();
        let pass = PassToMake {
            gateway: text("iss"),
            audience: text("aud"),
            door: door(&row["act"]),
            fingerprint: text("fp"),
            address: text("ip"),
            session_id: row["session_id"].as_str(),
        };
        let now = std::time::Duration::from_secs_f64(row["now"].as_f64().unwrap());
        let made = signer.make_pass(&pass, now.as_secs()).unwrap();
        let mut parts = made.strip_prefix("UtermGateway ").unwrap().split('.');
        let mut part = || -> Value {
            let data = BASE64_URL_SAFE_NO_PAD.decode(parts.next().unwrap());
            serde_json::from_slice(&data.unwrap()).unwrap()
        };
        assert_eq!(part(), row["header"]);
        let mut said = part();
        ids.push(said.as_object_mut().unwrap().remove("jti").unwrap());
        assert_eq!(&said, claims);
        let request = PassRequest {
            authorization: std::slice::from_ref(&made),
            other_credentials: false,
            door: pass.door,
            session_id: pass.session_id,
            now: row["now"].as_f64().unwrap(),
        };
        let verifier = PassVerifier::new(rules(&corpus, &Value::Null));
        verifier
            .verify(&request, |gateway| gateway == "office")
            .unwrap();
    }
    ids.sort_by_key(ToString::to_string);
    ids.dedup();
    assert_eq!(ids.len(), 3);
}

#[test]
fn a_new_key_is_read_back() {
    let signer = GatewaySigner::generate().unwrap();
    let again = GatewaySigner::from_pem(&signer.to_pem().unwrap()).unwrap();
    let pem = signer.public_pem().unwrap();
    assert_eq!(again.public_pem().unwrap(), pem);
    let one_line = pem.replace('\n', " ");
    let key = GatewayKey::from_pem(&pem).unwrap();
    assert_eq!(GatewayKey::from_pem(&one_line).unwrap(), key);
    let other = GatewaySigner::generate().unwrap().public_pem().unwrap();
    assert_ne!(GatewayKey::from_pem(&other).unwrap(), key);
    let error = GatewaySigner::from_pem(&pem).unwrap_err();
    assert_eq!(error, GatewayKeyError::NotPem);
    let shown = format!("{signer:?} {key:?}");
    assert_eq!(shown, "GatewaySigner(..) GatewayKey(..)");
}

/// An object in the place of a number, in the way the parser itself marks one.
#[test]
fn nothing_passes_for_a_number() {
    let corpus = corpus();
    let office = &corpus["keys"]["office"];
    let row = &rows(&corpus, "passes", 148)[0];
    let token = row["authorization"][0].as_str().unwrap();
    let claims = token.split('.').nth(1).unwrap();
    let claims = String::from_utf8(BASE64_URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
    let marked = r#""exp":{"$serde_json::private::Number":"1800000030"}"#;
    let claims = claims.replace(r#""exp":1800000030"#, marked);
    assert!(claims.contains(marked));
    assert!(!office.is_null());
    let header = token.split('.').next().unwrap();
    let spoiled = format!("{header}.{}.AAAA", BASE64_URL_SAFE_NO_PAD.encode(claims));
    let refused = text::read(&spoiled).err();
    assert_eq!(refused, Some(PassRefusal::Claims));
}
