// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The webhook identity provider, against a server in the test.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderValue;
use proptest::prelude::*;
use serde_json::{json, Value};

use super::super::webhook_idp::principal_from_answer;
use super::super::*;
use super::security::document;
use super::{
    clock, loopback, names, nowhere, plain, recorder, serve, signed, signed_at, KEY, NOW, NOW_S,
};
use crate::serverconfig::{Secret, UtermServerConfig};

fn options(url: &str) -> WebhookIdpOptions {
    WebhookIdpOptions {
        secret: Some(Secret::from(KEY)),
        ..WebhookIdpOptions::new(url)
    }
}

fn idp(options: WebhookIdpOptions) -> WebhookIdentityProvider {
    WebhookIdentityProvider::new(options, loopback(), clock(), None)
}

async fn ask(idp: &WebhookIdentityProvider) -> Option<Principal> {
    idp.authenticate(&AuthRequest::default()).await.unwrap()
}

fn user() -> Value {
    json!({"subject_id": "user-1", "roles": ["operator", "root"], "scopes": ["session.read"],
           "claims": {"team": "x"}, "display_name": "User One"})
}

#[tokio::test]
async fn a_signed_answer_names_the_principal() {
    let idp = idp(options(&serve(|_, _| signed(&user())).await));
    let principal = ask(&idp).await.unwrap();
    assert_eq!(
        (principal.subject_id.as_str(), principal.name()),
        ("user-1", "User One")
    );
    assert_eq!(names(&principal.roles), ["operator"]);
    assert_eq!(
        principal.scopes,
        BTreeSet::from(["session.read".to_owned()])
    );
    assert_eq!(principal.claims["team"], json!("x"));
    // The same answer again is a replay.
    assert_eq!(ask(&idp).await, None);
}

/// Signed ahead of this clock, an answer verifies for longer than the maximum
/// age, and so it has to be remembered for longer.
#[tokio::test]
async fn an_answer_is_a_replay_for_as_long_as_it_verifies() {
    for ahead in [-300, 0, 200, 300] {
        let url = serve(move |_, _| signed_at(NOW_S + ahead, 200, &user().to_string())).await;
        let clock = clock();
        let idp = WebhookIdentityProvider::new(options(&url), loopback(), clock.clone(), None);
        assert!(ask(&idp).await.is_some(), "{ahead}");
        for later in (20..=620).step_by(20) {
            clock.set_wall(NOW + f64::from(later));
            assert_eq!(ask(&idp).await, None, "{ahead} after {later}");
        }
    }
}

/// The reference's answers, one after another, at the times it was asked.
#[tokio::test]
async fn an_answer_counts_once_as_in_the_reference() {
    let golden = document("webhookanswers_golden.json");
    let cases = golden["idp_replay"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    for case in cases {
        let step = Arc::new(Mutex::new(Value::Null));
        let shown = Arc::clone(&step);
        let url = serve(move |_, _| {
            let step = shown.lock().unwrap().clone();
            let mut response = plain(200, step["body"].as_str().unwrap());
            for (name, key) in [
                ("x-uterm-signature", "signature"),
                ("x-uterm-timestamp", "timestamp"),
            ] {
                if let Some(value) = step[key].as_str() {
                    let value = HeaderValue::from_bytes(value.as_bytes()).unwrap();
                    response.headers_mut().insert(name, value);
                }
            }
            response
        })
        .await;
        let clock = clock();
        let options = WebhookIdpOptions {
            secret: golden["secret"].as_str().map(Secret::from),
            ..WebhookIdpOptions::new(&url)
        };
        let idp = WebhookIdentityProvider::new(options, loopback(), clock.clone(), None);
        for (at, next) in case["steps"].as_array().unwrap().iter().enumerate() {
            step.lock().unwrap().clone_from(next);
            clock.set_wall(next["at"].as_f64().unwrap());
            let subject = ask(&idp).await.map(|principal| principal.subject_id);
            assert_eq!(json!(subject), next["subject"], "{} {at}", case["name"]);
        }
    }
}

#[tokio::test]
async fn a_replay_is_seen_through_its_spelling() {
    let spelled = Arc::new(Mutex::new(0));
    let url = serve(move |_, _| {
        let mut response = signed(&user());
        let mut turn = spelled.lock().unwrap();
        *turn += 1;
        if *turn > 1 {
            let headers = response.headers_mut();
            let value = headers["x-uterm-signature"]
                .to_str()
                .unwrap()
                .replacen("sha256=", "SHA256= ", 1);
            headers.insert("x-uterm-signature", value.parse().unwrap());
        }
        response
    })
    .await;
    let idp = idp(options(&url));
    assert!(ask(&idp).await.is_some());
    assert_eq!(ask(&idp).await, None);
}

#[tokio::test]
async fn the_request_is_signed_and_carries_only_what_is_listed() {
    let seen = Arc::new(Mutex::new(None));
    let sink = seen.clone();
    let url = serve(move |headers, body| {
        *sink.lock().unwrap() = Some((headers.clone(), body.to_vec()));
        signed(&user())
    })
    .await;
    let mut options = options(&url);
    options.forward_headers = BTreeSet::from(["authorization".to_owned()]);
    options.forward_cookies = BTreeSet::from(["session".to_owned()]);
    let request = AuthRequest::default()
        .with_header("Authorization", "Bearer t")
        .with_header("X-Private", "no")
        .with_cookie("session", "abc")
        .with_cookie("Session", "no");
    let (trace, span) = ("4b".repeat(16), "c7".repeat(8));
    let _trace = provide_telemetry::set_trace_context(Some(trace.clone()), Some(span.clone()));
    idp(options).authenticate(&request).await.unwrap().unwrap();
    let (headers, body) = seen.lock().unwrap().take().unwrap();
    let header = |name: &str| headers[name].to_str().unwrap().to_owned();
    assert_eq!(header("traceparent"), format!("00-{trace}-{span}-01"));
    let (signature, timestamp) = (header("x-uterm-signature"), header("x-uterm-timestamp"));
    assert_eq!(timestamp, "1700000000.0");
    assert!(verify_webhook_signature(
        KEY,
        &body,
        Some(&signature),
        Some(&timestamp),
        NOW
    ));
    let nonce = header("x-uterm-nonce");
    assert_eq!(
        (nonce.len(), header("content-type").as_str()),
        (22, "application/json")
    );
    let expected = format!(
        r#"{{"headers":{{"authorization":"Bearer t"}},"cookies":{{"session":"abc"}},"action":"resolve_principal","nonce":"{nonce}"}}"#
    );
    assert_eq!(String::from_utf8(body).unwrap(), expected);
}

#[tokio::test]
async fn failures_deny_or_make_a_viewer() {
    let huge = json!({"subject_id": "u", "claims": {"x": "x".repeat(1 << 20)}});
    let answers: Vec<(&str, axum::response::Response)> = vec![
        ("unsigned", plain(200, &user().to_string())),
        ("an error", plain(500, "")),
        ("a redirect", plain(302, "")),
        ("not JSON", signed(&json!("text"))),
        ("too large", signed(&huge)),
    ];
    for (what, answer) in answers {
        let answer = Arc::new(Mutex::new(Some(answer)));
        let url = serve(move |_, _| answer.lock().unwrap().take().unwrap()).await;
        assert_eq!(ask(&idp(options(&url))).await, None, "{what}");
    }
    let (audit, events) = recorder();
    let mut options = options(&serve(|_, _| plain(503, "")).await);
    options.url.push_str("?key=hunter2");
    let idp = WebhookIdentityProvider::new(options, loopback(), clock(), Some(audit));
    assert_eq!(ask(&idp).await, None);
    let events = events.lock().unwrap();
    assert_eq!(events[0].action, "auth.webhook_idp_failure");
    assert_eq!(events[0].detail["error"], json!("HTTP status 503"));
    assert_eq!(events[0].detail.len(), 2, "that, and the url");
    assert!(!format!("{events:?}{idp:?}").contains("hunter2"));
}

#[tokio::test]
async fn a_signature_needs_a_secret() {
    let url = serve(|_, _| signed(&user())).await;
    for secret in [
        None,
        Some(Secret::from(" ")),
        Some(Secret::from("another-secret")),
    ] {
        let options = WebhookIdpOptions {
            secret,
            ..WebhookIdpOptions::new(&*url)
        };
        assert_eq!(ask(&idp(options)).await, None);
    }
    let options = WebhookIdpOptions {
        require_signed_response: false,
        ..WebhookIdpOptions::new(&*url)
    };
    assert!(ask(&idp(options)).await.is_some());
}

#[tokio::test]
async fn an_answer_is_bound_to_its_nonce() {
    let echo = |nonce: Option<&'static str>| {
        serve(move |headers, _| {
            let mut answer = user();
            let sent = headers["x-uterm-nonce"].to_str().unwrap();
            answer["nonce"] = json!(nonce.unwrap_or(sent));
            signed(&answer)
        })
    };
    let strict = |url: &str| WebhookIdpOptions {
        require_response_nonce: true,
        ..options(url)
    };
    let right = echo(None).await;
    assert!(ask(&idp(strict(&right))).await.is_some());
    assert!(ask(&idp(options(&right))).await.is_some());
    let wrong = echo(Some("another")).await;
    assert_eq!(ask(&idp(strict(&wrong))).await, None);
    assert_eq!(ask(&idp(options(&wrong))).await, None);
    let none = serve(|_, _| signed(&user())).await;
    assert_eq!(ask(&idp(strict(&none))).await, None);
}

#[tokio::test]
async fn a_slow_or_absent_service_fails() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let silent = format!("http://{}/", listener.local_addr().unwrap());
    let fast = |url: &str| WebhookIdpOptions {
        timeout_s: 0.05,
        ..options(url)
    };
    let asked = tokio::time::timeout(Duration::from_secs(10), ask(&idp(fast(&silent)))).await;
    assert_eq!(asked.unwrap(), None);
    drop(listener);
    for url in [
        &*silent,
        "",
        "not a url",
        "ftp://127.0.0.1/",
        "http://169.254.169.254/x",
    ] {
        assert_eq!(ask(&idp(fast(url))).await, None, "{url}");
    }
}

/// The request goes to the address that was checked, though the name resolves
/// to another a moment later. That one is refused when its turn comes.
#[tokio::test]
async fn a_name_that_changes_is_never_followed() {
    struct Flips(Mutex<u32>);

    #[async_trait::async_trait]
    impl Resolver for Flips {
        async fn resolve(&self, _: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
            let mut calls = self.0.lock().unwrap();
            *calls += 1;
            let ip = if *calls == 1 {
                "127.0.0.1"
            } else {
                "169.254.169.254"
            };
            Ok(vec![ip.parse().unwrap()])
        }
    }

    let (audit, events) = recorder();
    let egress = Egress::direct(Arc::new(Flips(Mutex::new(0))));
    let url = serve(|_, _| signed(&user())).await;
    let options = options(&url.replace("127.0.0.1", "idp.example"));
    let idp = WebhookIdentityProvider::new(options, egress, clock(), Some(audit));
    assert!(ask(&idp).await.is_some());
    assert!(events.lock().unwrap().is_empty());
    assert_eq!(ask(&idp).await, None);
    let events = events.lock().unwrap();
    let error = events[0].detail["error"].as_str().unwrap();
    assert!(error.contains("blocked metadata address"), "{error}");
}

#[tokio::test]
async fn a_name_is_resolved_by_the_given_resolver() {
    let url = serve(|_, _| signed(&user()))
        .await
        .replace("127.0.0.1", "idp.example");
    assert!(ask(&idp(options(&url))).await.is_some());
    let nowhere = nowhere();
    let idp = WebhookIdentityProvider::new(options(&url), nowhere, clock(), None);
    assert_eq!(ask(&idp).await, None);
}

/// The reference's answers, each taken for what it says or not at all.
#[test]
fn an_answer_names_somebody_as_in_the_reference() {
    let golden = document("webhookanswers_golden.json");
    let rows = golden["idp_principal"].as_array().unwrap();
    assert_eq!(rows.len(), 62);
    let mut differ = Vec::new();
    for row in rows {
        let read = principal_from_answer(row["answer"].to_string().as_bytes(), "n", false);
        let got = read.map_or(Value::Null, |one| {
            let mut roles = names(&one.roles);
            roles.sort_unstable();
            json!({
                "claims": one.claims, "display_name": one.display_name,
                "roles": roles, "scopes": one.scopes,
                "subject_id": one.subject_id, "tenant_id": one.tenant_id,
            })
        });
        if got != row["principal"] {
            differ.push(format!("{}: {got}", row["answer"]));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}

#[test]
fn answers_of_the_wrong_form_are_refused() {
    let read = |answer: Value| {
        principal_from_answer(answer.to_string().as_bytes(), "n", false).map_err(|e| e.to_string())
    };
    let plain = read(json!({"subject_id": "u"})).unwrap();
    assert_eq!(
        (names(&plain.roles), plain.scopes.len()),
        (vec!["viewer"], 0)
    );
    for bad in [
        json!({}),
        json!({"subject_id": 5}),
        json!({"subject_id": " "}),
        json!({"subject_id": "u", "roles": null}),
        json!({"subject_id": "u", "roles": 5}),
        // Read as no scopes, these would grant everything the role has.
        json!({"subject_id": "u", "scopes": null}),
        json!({"subject_id": "u", "scopes": [5]}),
        json!({"subject_id": "u", "scopes": "session.read"}),
        json!({"subject_id": "u", "claims": []}),
        json!({"subject_id": "u", "display_name": 5}),
        json!([]),
    ] {
        assert!(read(bad.clone()).is_err(), "{bad}");
    }
    assert!(principal_from_answer(b"\xff", "n", false).is_err());
}

#[tokio::test]
async fn the_configuration_chooses_the_provider() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let url = serve(move |_, body| {
        sink.lock()
            .unwrap()
            .push(serde_json::from_slice::<Value>(body).unwrap());
        signed(&user())
    })
    .await;
    let mut config = UtermServerConfig::default();
    config.auth.identity_provider = crate::serverconfig::IdentityProvider::Webhook;
    config.auth.webhook_idp_url = Some(url);
    config.auth.webhook_idp_secret = Some(Secret::from(KEY));
    config.auth.webhook_idp_forward_headers = vec!["X-Extra".to_owned()];
    let mut request = AuthRequest::default();
    for name in [
        "Authorization",
        "X-API-Key",
        "x-extra",
        "x-other",
        &config.auth.role_header,
    ] {
        request = request.with_header(name, "v");
    }
    request = request
        .with_cookie(&config.auth.token_cookie, "v")
        .with_cookie("other", "v");
    let idp = identity_provider_from_config(&config, None, clock(), None);
    assert_eq!(
        idp.authenticate(&request)
            .await
            .unwrap()
            .unwrap()
            .subject_id,
        "user-1"
    );
    let sent = seen.lock().unwrap().pop().unwrap();
    let role_header = config.auth.role_header.to_lowercase();
    let mut names: Vec<&str> = sent["headers"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    let mut expected = ["authorization", "x-api-key", "x-extra", &role_header];
    expected.sort_unstable();
    assert_eq!(names, expected);
    assert_eq!(sent["cookies"].as_object().unwrap().len(), 1);

    config.auth.identity_provider = crate::serverconfig::IdentityProvider::Local;
    config.auth.mode = "jwt".to_owned();
    let idp = identity_provider_from_config(&config, None, clock(), None);
    assert_eq!(
        idp.authenticate(&AuthRequest::default()).await.unwrap(),
        Some(anonymous())
    );
}

proptest! {
    #[test]
    fn any_answer_is_read_or_refused(answer in crate::pycompat::strategies::json(), roles in crate::pycompat::strategies::json()) {
        let _ = principal_from_answer(answer.to_string().as_bytes(), "n", true);
        let body = json!({"subject_id": "u", "roles": roles}).to_string();
        if let Ok(principal) = principal_from_answer(body.as_bytes(), "n", false) {
            let stated = roles.to_string().to_lowercase();
            prop_assert!(principal.roles.iter().all(|r| *r == Role::Viewer || stated.contains(r.as_str())));
        }
    }
}
