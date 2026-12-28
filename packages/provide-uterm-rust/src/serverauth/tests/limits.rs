// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The module at its limits, and what it logs.

use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::http::HeaderMap;

use super::super::outbound::HttpClient;
use super::super::*;
use super::security::document;
use super::{clock, loopback, plain, serve, shared};
use crate::fanout::FanOutPolicyGate as _;
use crate::hub::{
    BehavioralAuditGate as _, BehavioralThresholds, ConnectionHeuristics, PolicyAction,
    PolicyContext, PolicyDecision, PolicyGate as _,
};
use crate::testlog::logged;

#[test]
fn what_is_logged_says_so() {
    let (warned, told) = ("limits-test warning", "limits-test information");
    assert_eq!(logged(warned).len(), 0);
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

/// The time counts from when the name was looked up, on a server of any age.
#[tokio::test]
async fn a_name_is_remembered_for_its_lifespan() {
    let (inner, clock) = (Arc::new(Counting(AtomicUsize::new(0))), clock());
    let cache = CachingResolver::new(inner.clone(), shared(&clock));
    for (now, asked) in [
        (1e6, 1),
        (1e6 + EGRESS_DNS_TTL_S - 1.0, 1),
        (1e6 + EGRESS_DNS_TTL_S, 2),
    ] {
        clock.set_monotonic(now);
        cache.resolve("host").await.unwrap();
        assert_eq!(inner.0.load(Ordering::SeqCst), asked, "{now}");
    }
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_limit() {
    for (length, fits) in [(1 << 20, true), ((1 << 20) + 1, false)] {
        let url = serve(move |_, _| plain(200, &"x".repeat(length))).await;
        let client = HttpClient::new(std::time::Duration::from_secs(20), loopback());
        match client.get(&url, HeaderMap::new()).await {
            Ok(answer) => assert!(fits && answer.body.len() == length),
            Err(error) => assert!(!fits && matches!(error, WebhookError::TooLarge), "{error}"),
        }
    }
}

/// Whether the webhook of this name at `url` gave an answer that counts.
async fn taken(webhook: &str, url: &str) -> bool {
    let (egress, clock) = (loopback(), shared(&clock()));
    let context = PolicyContext {
        worker_id: "w1".to_owned(),
        ..PolicyContext::default()
    };
    let allows = |decision: PolicyDecision| decision.action == PolicyAction::Allow;
    let gate = WebhookPolicyGate::new(url, None, 20.0, egress.clone(), clock.clone());
    match webhook {
        "identity_provider" => {
            let options = WebhookIdpOptions {
                require_signed_response: false,
                timeout_s: 20.0,
                ..WebhookIdpOptions::new(url)
            };
            let idp = WebhookIdentityProvider::new(options, egress, clock, None);
            let found = idp.authenticate(&AuthRequest::default()).await;
            found.unwrap().is_some()
        }
        "authorization" => {
            let options = WebhookAuthzOptions {
                timeout_s: 20.0,
                ..WebhookAuthzOptions::new(url)
            };
            let provider = WebhookAuthorizationProvider::new(options, egress, clock);
            provider
                .is_admin(&Principal::new("alice", [Role::Viewer]))
                .await
        }
        "input_policy" => allows(gate.intercept_input("ls", &context).await.unwrap()),
        "fanout_policy" => allows(gate.intercept_fanout("ls", &context, "g").await.unwrap()),
        "behavioral_audit" => {
            let gate = WebhookBehavioralAuditGate::new(url, None, false, egress, clock);
            let heuristics = ConnectionHeuristics {
                cps: 1.0,
                jitter: 0.0,
                timestamp: 0.0,
            };
            let decided =
                gate.audit_connection(heuristics, &context, BehavioralThresholds::default());
            allows(decided.await.unwrap())
        }
        other => panic!("no webhook {other}"),
    }
}

/// The other webhooks are asked where they are: recording, PAM and sessions.
/// None gives an output policy here: that is a trait for those who embed the
/// server.
#[tokio::test]
async fn a_longer_answer_is_none() {
    let corpus = document("webhookanswers_golden.json");
    let rows = corpus["answer_limit"].as_array().unwrap();
    assert_eq!(rows.len(), 30);
    let elsewhere = ["recording", "pam_", "session_webhook", "output_policy"];
    let is_elsewhere = |name: &str| elsewhere.iter().any(|other| name.starts_with(other));
    let mut asked = 0;
    for row in rows {
        let webhook = row["webhook"].as_str().unwrap();
        if is_elsewhere(webhook) {
            continue;
        }
        let length = usize::try_from(row["padded_to"].as_u64().unwrap()).unwrap();
        let mut answer = row["body"].as_str().unwrap().to_owned();
        answer.extend(std::iter::repeat_n(
            ' ',
            length.saturating_sub(answer.len()),
        ));
        let url = serve(move |_, _| plain(200, &answer)).await;
        let got = taken(webhook, &url).await;
        assert_eq!(row["taken"], got, "{webhook} {length}");
        asked += 1;
    }
    assert_eq!(asked, 15);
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
    let verifier = JwtVerifier::from_key_text(&"k".repeat(32)).unwrap();
    let error = |length: usize| {
        let read = verifier.decode(&"a".repeat(length), &options, 0.0);
        read.unwrap_err().to_string()
    };
    assert_eq!(MAX_TOKEN_BYTES, 65_536);
    assert_eq!(error(MAX_TOKEN_BYTES), "Not enough segments");
    assert_eq!(error(MAX_TOKEN_BYTES + 1), "Token is too long");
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
    let authz = WebhookAuthzOptions::new(&url);
    let gate = WebhookPolicyGate::new(&url, Some(secret.into()), 1.0, loopback(), clock());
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
            format!("{:?}", jwks::JwksClient::new(url, loopback(), clock())),
        ),
        ("WebhookPolicyGate", format!("{gate:?}")),
        ("Egress { proxy: None", format!("{:?}", loopback())),
        (
            "CachingResolver",
            format!(
                "{:?}",
                CachingResolver::new(Arc::new(SystemResolver), clock())
            ),
        ),
        (
            "LocalIdentityProvider { mode: \"jwt\"",
            format!(
                "{:?}",
                LocalIdentityProvider::new(auth, Some(store), loopback(), clock(), None)
            ),
        ),
        (
            "WebhookIdentityProvider",
            format!(
                "{:?}",
                WebhookIdentityProvider::new(idp, loopback(), clock(), None)
            ),
        ),
        (
            "WebhookAuthorizationProvider",
            format!(
                "{:?}",
                WebhookAuthorizationProvider::new(authz, loopback(), clock())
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

/// Which quoted cookie values are bytes in octal, and which are themselves.
#[test]
fn cookies_are_unquoted_as_the_reference_does() {
    for (header, value) in [
        (r#"a="\101""#, Some("A")),
        (r#"a="\1""#, Some("1")),
        (r#"a="\12""#, Some("12")),
        (r#"a="\+12""#, Some("+12")),
        (r#"a="\477""#, Some("477")),
        (r#"a="\"b""#, Some("\"b")),
        // The later one counts, though it is blank.
        ("a=1; a=", None),
        ("a=1; =", Some("1")),
    ] {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("cookie", axum::http::HeaderValue::from_str(header).unwrap());
        let request = AuthRequest::from_headers(&headers, None);
        assert_eq!(request.cookie("a"), value, "{header}");
    }
}

/// A policy engine's word counts when its answer succeeded, and it is not told
/// the credentials in what it judges.
#[tokio::test]
async fn the_policy_gate_needs_a_success() {
    for (status, action) in [
        (200, PolicyAction::Allow),
        (201, PolicyAction::Deny),
        (500, PolicyAction::Deny),
    ] {
        let asked = Arc::new(Mutex::new(String::new()));
        let heard = Arc::clone(&asked);
        let url = super::serve(move |_, body| {
            *heard.lock().unwrap() = String::from_utf8_lossy(body).into_owned();
            super::plain(status, r#"{"action":"allow"}"#)
        })
        .await;
        let gate = WebhookPolicyGate::new(url, None, 5.0, super::loopback(), clock());
        let context = PolicyContext::default();
        let typed = "ls; echo password=hunter2hunter2";
        let decision = gate.intercept_input(typed, &context).await.unwrap();
        assert_eq!(decision.action, action, "{status}");
        let asked = asked.lock().unwrap();
        assert!(
            asked.contains("ls; echo") && !asked.contains("hunter2"),
            "{asked}"
        );
    }
}
