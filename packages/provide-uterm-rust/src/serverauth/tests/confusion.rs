// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpora of tokens signed with what anybody can know: the
//! text of the configured public key, or a member of a published key set.

use std::sync::Arc;

use serde_json::{json, Value};

use super::super::*;
use super::{jwt_config, loopback, plain, security, serve};
use crate::hub::ManualClock;
use crate::serverconfig::{AuthConfig, Secret, UtermServerConfig};

fn corpus(name: &str, want: usize) -> (Value, Vec<Value>, Arc<ManualClock>) {
    let cases = security::section("security_identity_golden.json", name, want);
    let mut whole = security::document("security_identity_golden.json");
    let section = whole[name].take();
    let clock = ManualClock::new(section["now"].as_f64().unwrap());
    clock.set_step(0.0);
    (section, cases, Arc::new(clock))
}

/// The settings of a row: `null` is the algorithms a config has by default.
fn settings(row: &Value) -> AuthConfig {
    let mut auth = AuthConfig {
        jwt_public_key_pem: None,
        worker_bearer_token: Some(Secret::from("w".repeat(32).as_str())),
        jwt_algorithms: AuthConfig::default().jwt_algorithms,
        ..jwt_config()
    };
    if let Some(names) = row["algorithms"].as_array() {
        let names = names.iter().map(|name| name.as_str().unwrap().to_owned());
        auth.jwt_algorithms = names.collect();
    }
    auth
}

fn starts(auth: &AuthConfig) -> bool {
    let mut config = UtermServerConfig {
        auth: auth.clone(),
        ..UtermServerConfig::default()
    };
    validate_startup(&mut config, &DevIdpOptions::default()).is_ok()
}

async fn outcome(auth: AuthConfig, clock: &Arc<ManualClock>, token: &str) -> &'static str {
    let provider = LocalIdentityProvider::new(auth, None, loopback(), clock.clone(), None);
    match provider.principal_from_jwt(token).await {
        Ok(caller) => {
            assert_eq!(caller.subject_id, "mallory");
            assert_eq!(caller.roles.last(), Some(&Role::Admin));
            "accepted"
        }
        Err(_) => "refused",
    }
}

/// The differing rows, if any, all at once.
fn agree(differ: &[String]) {
    assert!(
        differ.is_empty(),
        "{}:\n{}",
        differ.len(),
        differ.join("\n")
    );
}

#[tokio::test]
async fn a_public_key_makes_nobody_an_admin() {
    let (section, cases, clock) = corpus("jwt_key_confusion", 576);
    let mut differ = Vec::new();
    for row in &cases {
        let mut auth = settings(row);
        let key = section["keys"][row["key"].as_str().unwrap()].as_str();
        auth.jwt_public_key_pem = Some(Secret::from(key.unwrap()));
        let has_started = starts(&auth);
        let got = outcome(auth, &clock, row["token"].as_str().unwrap()).await;
        let (key, algorithms, signed) = (&row["key"], &row["algorithms"], &row["signed"]);
        let what = format!("{key} {algorithms} signed {signed}");
        if row["outcome"] != got {
            differ.push(format!("{what}: {got}"));
        }
        if has_started != (row["startup"] == "accepted") {
            differ.push(format!("{what}: starts {has_started}"));
        }
    }
    agree(&differ);
}

#[tokio::test]
async fn a_published_key_set_signs_nothing() {
    let (section, cases, clock) = corpus("jwks_key_confusion", 60);
    let published = json!({"keys": section["keys"]}).to_string();
    let url = serve(move |_, _| plain(200, &published)).await;
    let mut differ = Vec::new();
    for row in &cases {
        let mut auth = settings(row);
        auth.jwt_jwks_url = Some(url.clone());
        let is_hmac = row["algorithms"]
            .as_array()
            .unwrap()
            .contains(&json!("HS256"));
        assert_eq!(starts(&auth), !is_hmac, "{row}");
        let got = outcome(auth, &clock, row["token"].as_str().unwrap()).await;
        // A secret that is published is none: the reference takes the `oct` key
        // it finds there, though its server would not start with HMAC either.
        // Two rows: `algorithms` of ["HS256"] and of ["RS256", "HS256"].
        let is_secret = row["kid"] == "oct" && row["with"] == "secret" && is_hmac;
        let want = if is_secret {
            &json!("refused")
        } else {
            &row["outcome"]
        };
        if want != got {
            differ.push(format!(
                "{} {} {}: {got}",
                row["kid"], row["algorithms"], row["signed"]
            ));
        }
    }
    agree(&differ);
}

/// Kinds of key the reference reads and the library here does not: no token
/// signed with one is let in, whatever the settings allow.
const NOT_READ: [&str; 4] = ["Ed448", "Ed448, with alg", "P-521", "secp256k1"];

#[tokio::test]
async fn a_key_counts_for_its_own_algorithm_only() {
    let (mut section, cases, clock) = corpus("jwt_key_kinds", 48);
    let sets = section["jwks_cases"].take();
    let sets = sets.as_array().unwrap();
    assert_eq!(sets.len(), 114);
    let published = json!({"keys": section["keys"]}).to_string();
    let url = serve(move |_, _| plain(200, &published)).await;
    let mut differ = Vec::new();
    let mut accepted = 0;
    for row in cases.iter().chain(sets) {
        let mut auth = settings(row);
        let pem = row["pem"].as_str();
        let kind = pem.or(row["kid"].as_str()).unwrap();
        match pem {
            Some(pem) => {
                auth.jwt_public_key_pem = section["pems"][pem].as_str().map(Secret::from);
            }
            None => auth.jwt_jwks_url = Some(url.clone()),
        }
        let got = outcome(auth, &clock, row["token"].as_str().unwrap()).await;
        let want = if NOT_READ.contains(&kind) {
            &json!("refused")
        } else {
            &row["outcome"]
        };
        accepted += usize::from(got == "accepted");
        if want != got {
            let (algorithms, signed) = (&row["algorithms"], &row["signed"]);
            differ.push(format!("{kind} {algorithms} {signed}: {got}"));
        }
    }
    agree(&differ);
    assert_eq!(accepted, 14);
}
