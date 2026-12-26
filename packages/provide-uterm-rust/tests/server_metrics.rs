// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who reads the counters: whoever logged in, in every mode of authentication.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used)]

mod server_support;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use axum::Router;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{
    build_webhook_signature, validate_startup, ApiKeyStore, DevIdpOptions,
};
use provide_uterm::serverconfig::{IdentityProvider, Secret, UtermServerConfig};
use serde_json::{json, Value};
use server_support::{config, golden, token, TestServer};
use tokio::net::TcpListener;

const IDP_KEY: &str = "test-identity-webhook-key-of-forty-chars"; // pragma: allowlist secret

/// An identity webhook that knows one login.
async fn who_is(asked: Bytes) -> Response {
    let asked: Value = serde_json::from_slice(&asked).unwrap();
    if asked["headers"]["authorization"] != "Bearer vera" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let nonce = &asked["nonce"];
    let vera = json!({"subject_id": "vera", "roles": ["viewer"], "nonce": nonce}).to_string();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = now.as_secs().to_string();
    let signature = build_webhook_signature(IDP_KEY, vera.as_bytes(), &now);
    let headers = [
        ("x-uterm-signature", signature),
        ("x-uterm-timestamp", now),
        ("content-type", "application/json".to_owned()),
    ];
    (headers, vera).into_response()
}

async fn identity_webhook() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().fallback(who_is);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/who")
}

async fn in_mode(mode: &str, api_keys: bool) -> UtermServerConfig {
    let mut config = config();
    config.auth.mode = mode.to_owned();
    config.auth.api_keys_enabled = api_keys;
    config.auth.header_mode_acknowledged = true;
    if mode == "webhook" {
        config.auth.identity_provider = IdentityProvider::Webhook;
        config.auth.webhook_idp_url = Some(identity_webhook().await);
        config.auth.webhook_idp_secret = Some(Secret::from(IDP_KEY));
    }
    config
}

#[tokio::test]
async fn any_login_reads_the_counters_and_nobody_else_does() {
    let corpus = golden("metricsroutes");
    let rows = corpus["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 120);
    let home = tempfile::tempdir().unwrap();
    let mut differ = Vec::new();
    for asked in rows.chunks(12) {
        let mode = asked[0]["mode"].as_str().unwrap();
        let api_keys = asked[0]["api_keys"].as_bool().unwrap();
        let mut config = in_mode(mode, api_keys).await;
        let dev_token = home.path().join("dev_token");
        let dev_idp = DevIdpOptions {
            token_path: Some(dev_token.clone()),
            ..DevIdpOptions::default()
        };
        validate_startup(&mut config, &dev_idp).unwrap();
        let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
        let keys = Arc::new(ApiKeyStore::new(new_real_clock()));
        let scopes = BTreeSet::from(["viewer".to_owned()]);
        let key = keys.create_for_tenant("acme", "monitoring", scopes, None);
        let (key, _) = key.unwrap();
        let registry = Arc::new(MemoryRegistry::new());
        let server = ServerBuilder::new(config, core, registry.clone())
            .api_keys(keys)
            .test_mode(false)
            .build();
        let server = TestServer::run(server, registry).await;

        let bearer = |token: &str| vec![("authorization", format!("Bearer {token}"))];
        let login = match mode {
            "header" => vec![
                ("x-uterm-principal", "vera".to_owned()),
                ("x-uterm-role", "viewer".to_owned()),
            ],
            "webhook" => bearer("vera"),
            "dev_token" => bearer(std::fs::read_to_string(&dev_token).unwrap().trim()),
            _ => bearer(&token("vera", "viewer", json!({}))),
        };
        for row in asked {
            assert_eq!(
                (&row["mode"], &row["api_keys"]),
                (&json!(mode), &json!(api_keys))
            );
            let headers = match row["caller"].as_str().unwrap() {
                "nobody" => Vec::new(),
                "a made-up token" => bearer("nobody.knows.it"),
                "a made-up key" => vec![("x-api-key", "nobody-knows-it".to_owned())],
                "a login" => login.clone(),
                "a viewer's key" => vec![("x-api-key", key.expose().to_owned())],
                "a viewer's key as a bearer token" => bearer(key.expose()),
                other => panic!("nobody is {other}"),
            };
            let headers: Vec<_> = headers
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let path = row["path"].as_str().unwrap();
            let got = server.raw("GET", path, &headers, "").await.status;
            if row["status"] != got {
                differ.push(format!("{got} for {row}"));
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}
