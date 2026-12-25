// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's security corpora: whom to believe, and where not to go.

use serde_json::{json, Value};

use super::super::*;
use super::{claims, clock, jwt_config, loopback, names, plain, serve, session_named, KEY};
use crate::connectors::peer::check_peer;
use crate::serverconfig::{AuthConfig, Visibility};

fn section(file: &str, name: &str, want: usize) -> Vec<Value> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{dir}/{file}")).expect(file);
    let mut corpus: Value = serde_json::from_str(&text).expect(file);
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
    let provider = LocalIdentityProvider::new(auth, None, clock(), None);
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
    let provider = LocalIdentityProvider::new(jwt_config(), None, clock(), None);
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
