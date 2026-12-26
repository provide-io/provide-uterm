// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The webhook policy engine, against a server in the test.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::super::*;
use super::{clock, loopback, nowhere, plain, profile_of, serve, session_named, signed, KEY};
use crate::serverconfig::{Secret, UtermServerConfig};

fn provider(url: &str, secret: Option<&str>) -> WebhookAuthorizationProvider {
    let options = WebhookAuthzOptions {
        secret: secret.map(Secret::from),
        ..WebhookAuthzOptions::new(url)
    };
    WebhookAuthorizationProvider::new(options, loopback(), clock())
}

fn admin() -> Principal {
    let mut admin = Principal::new("root", [Role::Admin, Role::Viewer]);
    admin.scopes = ["*".to_owned()].into();
    admin.claims.insert("team".to_owned(), json!("x"));
    admin
}

#[tokio::test]
async fn each_decision_asks_its_own_question() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let sink = asked.clone();
    let url = serve(move |_, body| {
        sink.lock()
            .unwrap()
            .push(String::from_utf8(body.to_vec()).unwrap());
        signed(&json!({"allow": true}))
    })
    .await;
    let provider = provider(&url, Some(KEY));
    let (admin, session, profile) = (admin(), session_named("s1"), profile_of("p1", "bob"));
    let on_session = json!({"session_id": "s1"});
    let on_profile = json!({"profile_id": "p1"});
    let answers = [
        (
            provider
                .has_capability(&admin, Capability::TargetRead)
                .await,
            "graphical.target.read",
            json!({}),
        ),
        (provider.is_admin(&admin).await, "admin", json!({})),
        (
            provider.is_owner(&admin, &session).await,
            "session.owner",
            on_session.clone(),
        ),
        (
            provider.can_read_session(&admin, &session).await,
            "session.read",
            on_session.clone(),
        ),
        (
            provider.can_read_recording(&admin, &session).await,
            "session.recording.read",
            on_session.clone(),
        ),
        (
            provider.can_create_session(&admin).await,
            "session.control.create",
            json!({}),
        ),
        (
            provider
                .can_mutate_session(&admin, &session, Capability::SessionHijack)
                .await,
            "session.control.hijack",
            on_session,
        ),
        (
            provider.can_read_profile(&admin, &profile).await,
            "profile.read",
            on_profile.clone(),
        ),
        (
            provider.can_mutate_profile(&admin, &profile).await,
            "profile.mutate",
            on_profile,
        ),
    ];
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), answers.len());
    for (question, (allowed, action, context)) in asked.iter().zip(answers) {
        assert!(allowed, "{action}");
        let expected = format!(
            r#"{{"principal":{{"subject_id":"root","tenant_id":null,"roles":["viewer","admin"],"scopes":["*"],"claims":{{"team":"x"}}}},"action":"{action}","context":{context}}}"#
        );
        assert_eq!(*question, expected);
    }
}

#[tokio::test]
async fn only_a_clear_yes_is_a_yes() {
    let unsigned = json!({"allow": true}).to_string();
    let answers: Vec<(&str, axum::response::Response)> = vec![
        ("no", signed(&json!({"allow": false}))),
        ("a word", signed(&json!({"allow": "false"}))),
        ("a number", signed(&json!({"allow": 1}))),
        ("nothing", signed(&json!({}))),
        ("a list", signed(&json!([true]))),
        ("unsigned", plain(200, &unsigned)),
        ("an error", plain(500, &unsigned)),
        ("not JSON", plain(200, "allow")),
    ];
    for (what, answer) in answers {
        let answer = Arc::new(Mutex::new(Some(answer)));
        let url = serve(move |_, _| answer.lock().unwrap().take().unwrap()).await;
        assert!(
            !provider(&url, Some(KEY)).is_admin(&admin()).await,
            "{what}"
        );
    }
    let url = serve(move |_, _| plain(200, &unsigned)).await;
    assert!(
        provider(&url, None).is_admin(&admin()).await,
        "no secret, no signature"
    );
    assert!(!provider(&url, Some("other")).is_admin(&admin()).await);
    assert!(
        !provider("http://169.254.169.254/", None)
            .is_admin(&admin())
            .await
    );
    assert!(!provider("nonsense", None).is_admin(&admin()).await);
    let options = WebhookAuthzOptions::new("http://policy.example/");
    let lost = WebhookAuthorizationProvider::new(options, nowhere(), clock());
    assert!(!lost.is_admin(&admin()).await);
}

#[tokio::test]
async fn capabilities_and_browser_roles() {
    let answer = |body: Value| async move {
        let provider = provider(&serve(move |_, _| signed(&body)).await, Some(KEY));
        let capabilities = provider.capabilities_for(&admin()).await;
        (
            capabilities,
            provider
                .resolve_browser_role(&admin(), &session_named("s1"))
                .await,
        )
    };
    let (capabilities, role) =
        answer(json!({"capabilities": ["session.read", "fly", 5], "role": " Operator "})).await;
    assert_eq!((capabilities.len(), role), (1, Role::Operator));
    for (bad, role) in [
        (
            json!({"capabilities": "session.read", "role": "root"}),
            Role::Viewer,
        ),
        (json!({"role": 5}), Role::Viewer),
        (json!([]), Role::Viewer),
    ] {
        assert_eq!(answer(bad).await, (BTreeSet::default(), role));
    }
}

#[tokio::test]
async fn the_configuration_chooses_the_engine() {
    let mut config = UtermServerConfig::default();
    let local = authorization_service_from_config(&config, clock());
    assert!(local.is_admin(&admin()).await);
    config.governance.authz_webhook_url = Some("  ".to_owned());
    assert!(
        authorization_service_from_config(&config, clock())
            .is_admin(&admin())
            .await
    );
    config.governance.authz_webhook_url =
        Some(serve(|_, _| signed(&json!({"allow": false}))).await);
    config.governance.authz_webhook_secret = Some(Secret::from(KEY));
    assert!(
        !authorization_service_from_config(&config, clock())
            .is_admin(&admin())
            .await
    );
}

/// The configured secret signs what is asked, and the configured time is the
/// longest an answer is waited for.
#[tokio::test]
async fn the_configured_secret_and_timeout_are_used() {
    let mut config = UtermServerConfig::default();
    let url =
        serve(|headers, _| signed(&json!({"allow": headers.contains_key("x-uterm-signature")})))
            .await;
    config.governance.authz_webhook_url = Some(url);
    config.governance.authz_webhook_secret = Some(Secret::from(KEY));
    let service = authorization_service_from_config(&config, clock());
    assert!(service.is_admin(&admin()).await);

    // Accepts connections, and never answers.
    let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = silent.local_addr().unwrap();
    config.governance.authz_webhook_url = Some(format!("http://{address}/"));
    config.governance.authz_webhook_timeout_s = 0.05;
    let service = authorization_service_from_config(&config, clock());
    let (asked, admin) = (std::time::Instant::now(), admin());
    assert!(!service.is_admin(&admin).await);
    // The default is two seconds.
    assert!(asked.elapsed().as_secs_f64() < 1.5);
}

/// Without an address there is no policy; a blank one is a policy that never
/// answers, not none.
#[test]
fn a_policy_is_configured_by_its_address() {
    let mut config = UtermServerConfig::default();
    for (url, is_some) in [
        (None, false),
        (Some(""), false),
        (Some(" "), true),
        (Some("http://127.0.0.1/"), true),
    ] {
        config.governance.policy_webhook_url = url.map(str::to_owned);
        let gate = policy_gate_from_config(&config, &super::shared(&clock()));
        assert_eq!(gate.is_some(), is_some, "{url:?}");
    }
}
