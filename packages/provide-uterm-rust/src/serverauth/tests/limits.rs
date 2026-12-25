// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The module at its limits, and what it logs.

use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;

use super::super::outbound::HttpClient;
use super::super::*;
use super::{clock, plain, serve, shared};
use crate::testlog::logged;

#[test]
fn what_is_logged_says_so() {
    let (warned, told) = ("limits-test warning", "limits-test information");
    assert!(logged(warned).is_empty());
    super::super::warn(warned);
    super::super::info(told);
    let [warning] = &logged(warned)[..] else {
        panic!("one record");
    };
    assert!(warning.to_uppercase().contains("WARN") && warning.contains("uterm.serverauth"));
    let [information] = &logged(told)[..] else {
        panic!("one record");
    };
    assert!(information.to_uppercase().contains("INFO"));
}

#[test]
fn a_token_file_is_read_up_to_its_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token");
    let read = |length: usize| {
        std::fs::write(&path, format!("t{}", " ".repeat(length - 1))).unwrap();
        read_dev_token(Some(&path))
    };
    assert_eq!(
        read(65_536)
            .map(|token| token.expose().to_owned())
            .as_deref(),
        Some("t")
    );
    std::fs::write(&path, "t".repeat(65_537)).unwrap();
    let cut = read_dev_token(Some(&path)).expect("a token");
    assert_eq!(cut.expose().len(), 65_536);
}

const MAX_CACHED_HOSTS: usize = 1024;

struct Counting(AtomicUsize);

#[async_trait]
impl Resolver for Counting {
    async fn resolve(&self, _: &str) -> std::io::Result<Vec<IpAddr>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec!["8.8.8.8".parse().unwrap()])
    }
}

#[tokio::test]
async fn so_many_names_are_remembered() {
    let inner = Arc::new(Counting(AtomicUsize::new(0)));
    let cache = CachingResolver::new(inner.clone(), shared(&clock()));
    for host in 0..=MAX_CACHED_HOSTS {
        cache.resolve(&host.to_string()).await.unwrap();
    }
    let asked = || inner.0.load(Ordering::SeqCst);
    assert_eq!(asked(), MAX_CACHED_HOSTS + 1);
    cache
        .resolve(&(MAX_CACHED_HOSTS - 1).to_string())
        .await
        .unwrap();
    assert_eq!(asked(), MAX_CACHED_HOSTS + 1, "the last that fit");
    cache.resolve(&MAX_CACHED_HOSTS.to_string()).await.unwrap();
    assert_eq!(asked(), MAX_CACHED_HOSTS + 2, "one too many");
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_limit() {
    for (length, fits) in [(1 << 20, true), ((1 << 20) + 1, false)] {
        let url = serve(move |_, _| plain(200, &"x".repeat(length))).await;
        let client = HttpClient::new(std::time::Duration::from_secs(20), None);
        match client.get(&url).await {
            Ok(body) => assert!(fits && body.len() == length),
            Err(error) => assert!(!fits && matches!(error, WebhookError::TooLarge), "{error}"),
        }
    }
}

#[test]
fn a_token_may_be_as_long_as_the_limit() {
    let options = JwtOptions {
        algorithms: vec!["HS256".to_owned()],
        issuer: None,
        audience: None,
        leeway: 0.0,
        require: Vec::new(),
    };
    let verifier = JwtVerifier::from_key_text(&"k".repeat(MIN_HMAC_KEY_BYTES)).unwrap();
    let error = |length: usize| {
        let read = verifier.decode(&"a".repeat(length), &options, 0.0);
        read.unwrap_err().to_string()
    };
    assert_eq!(MAX_TOKEN_BYTES, 65_536);
    assert_eq!(error(MAX_TOKEN_BYTES), "Not enough segments");
    assert_eq!(error(MAX_TOKEN_BYTES + 1), "Token is too long");
    assert!(JwtVerifier::from_key_text(&"k".repeat(MIN_HMAC_KEY_BYTES - 1)).is_err());
}

/// Debug output ends up in logs: it names the type, and holds none of what
/// authenticates somebody.
#[test]
fn debug_output_holds_no_credentials() {
    let secret = "hunter2-hunter2-hunter2-hunter2-hunter2"; // pragma: allowlist secret
    let url = format!("https://idp.example/hook?key={secret}");
    let store = Arc::new(ApiKeyStore::new(clock()));
    let (raw, key) = store
        .create("ci", ["admin".to_owned()].into(), None)
        .unwrap();
    let mut principal = Principal::new("alice", [Role::Admin]);
    principal.claims.insert("token".to_owned(), secret.into());
    let request = AuthRequest::default()
        .with_header("authorization", secret)
        .with_cookie("session", secret)
        .with_source_ip([127, 0, 0, 1].into());
    let mut auth = super::jwt_config();
    auth.jwt_public_key_pem = Some(secret.into());
    let idp = WebhookIdpOptions {
        secret: Some(secret.into()),
        ..WebhookIdpOptions::new(&url)
    };
    let resolver = super::loopback;
    let authz = WebhookAuthzOptions::new(&url);
    let gate = WebhookPolicyGate::new(&url, Some(secret.into()), 1.0, resolver(), clock());
    let options = DevIdpOptions {
        token_path: Some("/tokens/dev".into()),
        ..DevIdpOptions::default()
    };
    let printed = [
        ("ApiKey { key_id:", format!("{key:?}")),
        ("ApiKeyStore { keys: 1", format!("{store:?}")),
        (
            "Principal { subject_id: \"alice\"",
            format!("{principal:?}"),
        ),
        (
            "AuthRequest { headers: [\"authorization\"]",
            format!("{request:?}"),
        ),
        (
            "DevIdpOptions { token_path: Some(\"/tokens/dev\")",
            format!("{options:?}"),
        ),
        (
            "AuthorizationService",
            format!("{:?}", AuthorizationService::default()),
        ),
        (
            "JwksClient",
            format!("{:?}", jwks::JwksClient::new(url, clock())),
        ),
        ("WebhookPolicyGate", format!("{gate:?}")),
        (
            "CachingResolver",
            format!("{:?}", CachingResolver::new(resolver(), clock())),
        ),
        (
            "LocalIdentityProvider { mode: \"jwt\"",
            format!(
                "{:?}",
                LocalIdentityProvider::new(auth, Some(store), clock(), None)
            ),
        ),
        (
            "WebhookIdentityProvider",
            format!(
                "{:?}",
                WebhookIdentityProvider::new(idp, resolver(), clock(), None)
            ),
        ),
        (
            "WebhookAuthorizationProvider",
            format!(
                "{:?}",
                WebhookAuthorizationProvider::new(authz, resolver(), clock())
            ),
        ),
    ];
    for (starts, printed) in printed {
        assert!(printed.starts_with(starts), "{printed}");
        assert!(
            !printed.contains(secret) && !printed.contains(raw.expose()),
            "{printed}"
        );
    }
}
