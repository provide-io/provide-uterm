// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's security corpora: whom to believe, and where not to go.

use axum::http::HeaderName;
use serde_json::{json, Value};

use super::super::*;
use super::{claims, clock, jwt_config, loopback, names, plain, serve, session_named, KEY};
use crate::connectors::peer::check_peer;
use crate::fanout::FanOutPolicyGate as _;
use crate::hub::{
    BehavioralAuditGate as _, BehavioralThresholds, ConnectionHeuristics, PolicyAction,
    PolicyContext, PolicyGate as _,
};
use crate::serverconfig::{AuthConfig, Secret, Visibility};

pub(super) fn document(file: &str) -> Value {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{dir}/{file}")).expect(file);
    serde_json::from_str(&text).expect(file)
}

pub(super) fn section(file: &str, name: &str, want: usize) -> Vec<Value> {
    let mut corpus = document(file);
    let mut section = corpus[name].take();
    let rows = if section.is_array() {
        section
    } else {
        section["cases"].take()
    };
    let Value::Array(rows) = rows else {
        panic!("{name} has no rows");
    };
    assert_eq!(rows.len(), want, "{name}");
    rows
}

#[tokio::test]
async fn cookies_complete_no_identity_a_proxy_sent() {
    let auth = AuthConfig {
        mode: "header".to_owned(),
        ..AuthConfig::default()
    };
    let provider = LocalIdentityProvider::new(auth, None, loopback(), clock(), None);
    for row in section("security_identity_golden.json", "header_mode", 9) {
        let mut request = AuthRequest::default().with_source_ip([127, 0, 0, 1].into());
        for (name, value) in row["headers"].as_object().unwrap() {
            request = request.with_header(name, value.as_str().unwrap());
        }
        for (name, value) in row["cookies"].as_object().unwrap() {
            request = request.with_cookie(name, value.as_str().unwrap());
        }
        let principal = provider.resolve(&request).await.unwrap();
        let got = json!([
            principal.subject_id,
            names(&principal.roles),
            principal.tenant_id
        ]);
        let want = json!([row["subject"], row["roles"], row["tenant"]]);
        assert_eq!(got, want, "{}", row["name"]);
    }
}

#[tokio::test]
async fn a_malformed_session_scope_refuses_the_token() {
    let provider = LocalIdentityProvider::new(jwt_config(), None, loopback(), clock(), None);
    for row in section("security_identity_golden.json", "admin_session_scope", 14) {
        let name = &row["name"];
        let mut claims = claims(json!({"roles": "admin"}));
        claims.extend(object(row["claims"].clone()).unwrap());
        let token = devidp::sign_hs256(&claims, KEY);
        let read = provider.principal_from_jwt(&token).await;
        if row["refused"] == true {
            let want = JwtError::Claim("invalid admin_session_scope claim");
            assert_eq!(read.unwrap_err(), want, "{name}");
            continue;
        }
        let principal = read.unwrap();
        assert_eq!(json!(principal.admin_session_scope), row["scope"], "{name}");
        // An admin of that session, and of no other.
        let everywhere = row["scope"].is_null();
        let reads = |id: &str| {
            let mut session = session_named(id);
            session.visibility = Visibility::Private;
            let principal = &principal;
            async move {
                LocalAuthorizationProvider
                    .can_read_session(principal, &session)
                    .await
            }
        };
        assert_eq!(
            LocalAuthorizationProvider.is_admin(&principal).await,
            everywhere
        );
        assert_eq!(reads("elsewhere").await, everywhere, "{name}");
        assert!(
            reads(row["scope"].as_str().unwrap_or("any")).await,
            "{name}"
        );
    }
}

#[tokio::test]
async fn only_the_literal_true_allows() {
    for row in section("security_identity_golden.json", "webhook_allow", 12) {
        let body = row["body"].as_str().unwrap().to_owned();
        let url = serve(move |_, _| plain(200, &body)).await;
        let options = WebhookAuthzOptions::new(url);
        let provider = WebhookAuthorizationProvider::new(options, loopback(), clock());
        let allowed = provider
            .is_admin(&Principal::new("alice", [Role::Viewer]))
            .await;
        assert_eq!(json!(allowed), row["allowed"], "{}", row["name"]);
    }
}

/// Asks one governance gate, whose service answers as `row` says.
async fn asked(row: &Value, gate: &str) -> &'static str {
    let (status, body) = (row["status"].as_u64().unwrap(), row["body"].clone());
    let signature = row["headers"].as_object().unwrap().clone();
    let url = serve(move |_, _| {
        let mut answer = plain(status.try_into().unwrap(), body.as_str().unwrap());
        for (name, value) in &signature {
            let name = HeaderName::try_from(name.as_str()).unwrap();
            let value = value.as_str().unwrap().parse().unwrap();
            answer.headers_mut().insert(name, value);
        }
        answer
    })
    .await;
    let secret = row["secret"].as_str().map(Secret::from);
    let context = PolicyContext::default();
    let policy = || WebhookPolicyGate::new(&url, secret.clone(), 5.0, loopback(), clock());
    let behavioral = |fail_open| {
        WebhookBehavioralAuditGate::new(&url, secret.clone(), fail_open, loopback(), clock())
    };
    let (heuristics, thresholds) = (
        ConnectionHeuristics {
            cps: 1.0,
            jitter: 0.0,
            timestamp: 0.0,
        },
        BehavioralThresholds::default(),
    );
    let answer = match gate {
        "input" => policy().intercept_input("ls", &context).await,
        "fanout" => policy().intercept_fanout("ls", &context, "g").await,
        "behavioral" | "behavioral_fail_open" => {
            let gate = behavioral(gate == "behavioral_fail_open");
            gate.audit_connection(heuristics, &context, thresholds)
                .await
        }
        other => panic!("no gate {other}"),
    };
    match answer.unwrap().action {
        PolicyAction::Allow => "allow",
        PolicyAction::Deny => "deny",
        PolicyAction::Hold => "hold",
    }
}

/// The corpus's `output` gate has no counterpart: this port asks no webhook for
/// redaction rules.
#[tokio::test]
async fn a_gate_acts_only_on_an_answer_its_service_signed() {
    for row in section("security_identity_golden.json", "governance_answers", 7) {
        for gate in ["input", "fanout", "behavioral", "behavioral_fail_open"] {
            let want = &row["outcome"][gate];
            assert_eq!(asked(&row, gate).await, want, "{gate}: {}", row["name"]);
        }
    }
}

#[test]
fn a_signature_names_the_instant_it_was_made() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_identity_golden.json"
    );
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let corpus = &corpus["webhook_timestamps"];
    let secret = corpus["secret"].as_str().unwrap();
    let body = corpus["body"].as_str().unwrap().as_bytes();
    let now = corpus["now"].as_f64().unwrap();
    for row in section("security_identity_golden.json", "webhook_timestamps", 14) {
        let timestamp = row["timestamp"].as_str().unwrap();
        let signature = build_webhook_signature(secret, body, timestamp);
        assert_eq!(json!(signature), row["signature"], "{timestamp}");
        let verifies =
            verify_webhook_signature(secret, body, Some(&signature), Some(timestamp), now);
        assert_eq!(json!(verifies), row["verifies"], "{timestamp}");
    }
}

#[test]
fn a_zone_hides_no_address() {
    for row in section("security_connectors_golden.json", "egress_zone_ids", 9) {
        let address = row["address"].as_str().unwrap();
        for (strict, want) in [(false, "permissive_blocked"), (true, "strict_blocked")] {
            let checked = assert_ip_allowed(address, strict);
            let blocked = matches!(checked, Err(EgressError::Blocked(_)));
            assert_eq!(json!(blocked), row[want], "{address}");
            assert_eq!(checked.is_err(), blocked, "{address}");
            // The connectors' own check of the peer they reached.
            let blocked = check_peer(address, strict).is_err();
            assert_eq!(json!(blocked), row[want], "{address}");
        }
    }
}
