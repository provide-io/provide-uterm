// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the server refuses to start with.

use serde_json::json;

use super::super::*;
use super::security::section;
use super::{clock, KEY};
use crate::serverconfig::{
    ConfigValue, Environment, IdentityProvider as Idp, Secret, SecurityMode, UtermServerConfig,
};

const PUBLIC: &str = "0.0.0.0";

#[test]
fn hosted_diagnostics_warn_about_header_mode_without_the_proxy_address() {
    use crate::testlog::logged;

    let data = std::fs::read_to_string("../../spec/hosted_diagnostics.json").unwrap();
    let fixture: serde_json::Value = serde_json::from_str(&data).unwrap();
    let proxy = fixture["proxy"].as_str().unwrap();
    let mut header = config("header", PUBLIC);
    header.auth.header_mode_acknowledged = true;
    header.auth.trusted_proxy_ips = vec![proxy.to_owned()];
    let event = "auth_mode=header: trusting";
    let before = logged(event).len();
    assert_eq!(refused(header), "ok");
    assert!(logged(event).len() > before);
    assert_eq!(logged(proxy).len(), 0);
}

fn config(mode: &str, host: &str) -> UtermServerConfig {
    let mut config = UtermServerConfig::default();
    config.server.host = host.to_owned();
    config.auth.mode = mode.to_owned();
    config.auth.worker_bearer_token = Some(Secret::from("w".repeat(32).as_str()));
    config.auth.jwt_public_key_pem = Some(Secret::from(KEY));
    config.auth.jwt_algorithms = vec!["HS256".to_owned()];
    config
}

/// The setting the configuration is refused for, `ok` if it is not.
fn refused(mut config: UtermServerConfig) -> &'static str {
    let dir = tempfile::tempdir().unwrap();
    let options = DevIdpOptions {
        token_path: Some(dir.path().join("token")),
        clock: clock(),
        ..DevIdpOptions::default()
    };
    match validate_startup(&mut config, &options) {
        Ok(()) => "ok",
        Err(error) => {
            let text = error.to_string();
            assert!(!text.contains(KEY) && !text.contains("hunter2"), "{text}");
            error.field().unwrap()
        }
    }
}

type Change = fn(&mut UtermServerConfig);

fn check(mode: &str, host: &str, cases: &[(Change, &str)]) {
    for (index, (change, field)) in cases.iter().enumerate() {
        let mut config = config(mode, host);
        change(&mut config);
        assert_eq!(refused(config), *field, "case {index} of {mode} on {host}");
    }
}

#[test]
fn modes() {
    for (mode, host, field) in [
        ("jwt", PUBLIC, "ok"),
        (" JWT ", "::1", "ok"),
        ("dev_token", "localhost", "ok"),
        ("dev_token", PUBLIC, "server.host"),
        ("dev_token", "127.0.0.2", "server.host"),
        ("dev", "127.0.0.1", "auth.mode"),
        ("none", "127.0.0.1", "auth.mode"),
        ("", "127.0.0.1", "auth.mode"),
        ("api_key", PUBLIC, "ok"),
        ("webhook", PUBLIC, "ok"),
        ("oauth", "127.0.0.1", "auth.mode"),
        ("header", "127.0.0.1", "auth.header_mode_acknowledged"),
    ] {
        assert_eq!(refused(config(mode, host)), field, "{mode} on {host}");
    }
}

/// Without an address it would start and refuse every login.
#[test]
fn a_webhook_that_says_who_is_calling_has_an_address() {
    const URL: &str = "https://idp.example.com/verify";
    for mode in ["jwt", "dev_token", "webhook"] {
        for (url, field) in [
            (None, "auth.webhook_idp_url"),
            (Some(""), "auth.webhook_idp_url"),
            (Some(" \t"), "auth.webhook_idp_url"),
            (Some(URL), "ok"),
        ] {
            let mut config = config(mode, "127.0.0.1");
            config.auth.webhook_idp_url = url.map(str::to_owned);
            assert_eq!(refused(config.clone()), "ok", "{mode} {url:?}");
            config.auth.identity_provider = Idp::Webhook;
            assert_eq!(refused(config), field, "{mode} {url:?}");
        }
    }
}

#[test]
fn header_mode_needs_trusted_proxies() {
    let acknowledged: Change = |c| c.auth.header_mode_acknowledged = true;
    check("header", "127.0.0.1", &[(acknowledged, "ok")]);
    check(
        "header",
        PUBLIC,
        &[
            (acknowledged, "auth.trusted_proxy_ips"),
            (
                |c| {
                    c.auth.header_mode_acknowledged = true;
                    c.auth.trusted_proxy_ips = vec!["10.0.0.1".to_owned(), "::1".to_owned()];
                },
                "ok",
            ),
            (
                |c| {
                    c.auth.header_mode_acknowledged = true;
                    c.auth.trusted_proxy_ips = vec!["10.0.0.0/8".to_owned()];
                },
                "auth.trusted_proxy_ips",
            ),
        ],
    );
}

#[test]
fn secrets_must_be_real_when_reachable() {
    check(
        "jwt",
        PUBLIC,
        &[
            (
                |c| c.auth.worker_bearer_token = None,
                "auth.worker_bearer_token",
            ),
            (
                |c| c.auth.worker_bearer_token = Some(Secret::from("")),
                "auth.worker_bearer_token",
            ),
            (
                |c| c.auth.worker_bearer_token = Some(Secret::from(" ".repeat(40).as_str())),
                "auth.worker_bearer_token",
            ),
            (
                |c| c.auth.jwt_public_key_pem = Some(Secret::from(" ".repeat(40).as_str())),
                "auth.jwt_public_key_pem",
            ),
            (
                |c| c.auth.worker_bearer_token = Some(Secret::from("hunter2")),
                "auth.worker_bearer_token",
            ),
            (
                |c| {
                    c.auth.worker_bearer_token =
                        Some(Secret::from("please-ChangeMe-before-you-deploy-this"));
                },
                "auth.worker_bearer_token",
            ),
            (
                |c| c.auth.jwt_public_key_pem = Some(Secret::from("jwt-secret")),
                "auth.jwt_public_key_pem",
            ),
            (
                |c| c.auth.jwt_public_key_pem = Some(Secret::from("hunter2")),
                "auth.jwt_public_key_pem",
            ),
            (
                |c| {
                    c.auth.identity_provider = Idp::Webhook;
                    c.auth.webhook_idp_secret = Some(Secret::from("hunter2"));
                },
                "auth.webhook_idp_secret",
            ),
            (
                |c| {
                    c.auth.identity_provider = Idp::Webhook;
                    c.auth.webhook_idp_secret = Some(Secret::from("secret"));
                },
                "auth.webhook_idp_secret",
            ),
            (
                |c| c.auth.webhook_idp_secret = Some(Secret::from("hunter2")),
                "ok",
            ),
        ],
    );
    check(
        "jwt",
        "127.0.0.1",
        &[
            (
                |c| c.auth.worker_bearer_token = Some(Secret::from("hunter2")),
                "ok",
            ),
            (
                |c| c.auth.worker_bearer_token = None,
                "auth.worker_bearer_token",
            ),
            (
                |c| {
                    c.auth.worker_bearer_token = Some(Secret::from("hunter2"));
                    c.auth.require_jwt_in_production = true;
                },
                "auth.worker_bearer_token",
            ),
        ],
    );
}

#[test]
fn jwt_keys_and_algorithms_must_fit() {
    const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGb9ECWmEzf6FQbrBZ9w7lshQhqowtrbLDFw4rXAxZuE=\n-----END PUBLIC KEY-----";
    check(
        "jwt",
        "127.0.0.1",
        &[
            (|c| c.auth.jwt_algorithms = vec![], "auth.jwt_algorithms"),
            (
                |c| c.auth.jwt_algorithms = vec![" None ".to_owned()],
                "auth.jwt_algorithms",
            ),
            (
                |c| c.auth.jwt_algorithms = vec!["HS256".to_owned(), "RS256".to_owned()],
                "auth.jwt_algorithms",
            ),
            (
                |c| c.auth.jwt_public_key_pem = Some(Secret::from(PEM)),
                "auth.jwt_algorithms",
            ),
            (
                |c| c.auth.jwt_jwks_url = Some("https://idp.example/keys".to_owned()),
                "auth.jwt_algorithms",
            ),
            (
                |c| c.auth.jwt_public_key_pem = None,
                "auth.jwt_public_key_pem",
            ),
            (
                |c| {
                    c.auth.jwt_public_key_pem = Some(Secret::from(PEM));
                    c.auth.jwt_algorithms = vec!["EdDSA".to_owned()];
                },
                "ok",
            ),
            (
                |c| {
                    c.auth.jwt_public_key_pem = None;
                    c.auth.jwt_jwks_url = Some("https://idp.example/keys".to_owned());
                    c.auth.jwt_algorithms = vec!["RS256".to_owned()];
                },
                "ok",
            ),
        ],
    );
}

#[test]
fn relaxed_settings_stay_on_loopback() {
    let cases: [(Change, &str); 4] = [
        // Which answers must be signed is nothing to a server that asks nobody.
        (|c| c.auth.webhook_idp_require_signed_response = false, "ok"),
        (|c| c.security.mode = SecurityMode::Dev, "security.mode"),
        (
            |c| {
                c.auth.identity_provider = Idp::Webhook;
                c.auth.webhook_idp_require_signed_response = false;
                c.auth.webhook_idp_url = Some("https://idp.example.com/verify".to_owned());
            },
            "auth.webhook_idp_require_signed_response",
        ),
        (
            |c| {
                c.security.mode = SecurityMode::Dev;
                c.security.dev_mode_acknowledged = true;
                c.environment = Environment::Dev;
            },
            "ok",
        ),
    ];
    let production: Vec<_> = cases
        .iter()
        .map(|(change, field)| (*change, *field))
        .collect();
    for (index, (change, field)) in production.iter().enumerate() {
        for (host, expected) in [(PUBLIC, *field), ("127.0.0.1", "ok")] {
            let mut config = config("jwt", host);
            config.environment = Environment::Production;
            change(&mut config);
            assert_eq!(refused(config), expected, "case {index} on {host}");
        }
    }
}

#[test]
fn a_dev_token_start_is_a_jwt_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token");
    let options = DevIdpOptions {
        token_path: Some(path.clone()),
        clock: clock(),
        ..DevIdpOptions::default()
    };
    let mut config = UtermServerConfig::default();
    config.auth.mode = "dev_token".to_owned();
    validate_auth_config(&mut config, &options).unwrap();
    assert_eq!((config.auth.mode.as_str(), path.exists()), ("jwt", true));
    let bad = DevIdpOptions {
        token_path: Some(path.join("under-a-file")),
        ..options
    };
    config.auth.mode = "dev_token".to_owned();
    let error = validate_auth_config(&mut config, &bad).unwrap_err();
    assert_eq!(error.field(), None);
}

/// Refusals that name the same setting say what is wrong with it.
#[test]
fn refusals_say_what_is_wrong() {
    let public_key = |key: &str| {
        let mut config = config("jwt", PUBLIC);
        config.auth.jwt_public_key_pem = Some(Secret::from(key));
        config
    };
    for (mut config, message) in [
        (config("dev", "127.0.0.1"), "have been removed"),
        (config("none", "127.0.0.1"), "have been removed"),
        (public_key("jwt-secret"), "known placeholder"),
        (public_key("hunter2"), "HMAC shared secret shorter than 32"),
    ] {
        let error = validate_auth_config(&mut config, &DevIdpOptions::default()).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
    // A key that is not used is not judged.
    let mut header = config("header", PUBLIC);
    header.auth.header_mode_acknowledged = true;
    header.auth.trusted_proxy_ips = vec!["10.0.0.1".to_owned()];
    header.auth.jwt_public_key_pem = Some(Secret::from("jwt-secret"));
    assert_eq!(refused(header), "ok");
}

/// The server starts, and its log says why nobody can log in with a token.
#[test]
fn a_key_that_checks_nothing_is_reported() {
    const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGb9ECWmEzf6FQbrBZ9w7lshQhqowtrbLDFw4rXAxZuE=\n-----END PUBLIC KEY-----";
    let jwks = Some("https://idp.example/keys");
    for (mode, algorithm, key, jwks, reason) in [
        ("jwt", "HS256", "short", None, None),
        ("jwt", "EdDSA", PEM, None, None),
        ("jwt", "RS256", KEY, jwks, None),
        ("header", "hs256", KEY, None, None),
        ("api_key", "HS256", KEY, None, Some("'api_key' takes API")),
        (
            "jwt",
            "hs256",
            KEY,
            None,
            Some("names no supported algorithm"),
        ),
        ("jwt", "RS256", KEY, None, Some("is no public key")),
        ("jwt", "RS256", KEY, Some(""), Some("is no public key")),
        (
            "jwt",
            "RS256",
            "-----BEGIN X",
            None,
            Some("Could not parse"),
        ),
    ] {
        let mut config = config("jwt", "127.0.0.1");
        config.auth.jwt_algorithms = vec![algorithm.to_owned()];
        config.auth.jwt_public_key_pem = Some(Secret::from(key));
        config.auth.jwt_jwks_url = jwks.map(str::to_owned);
        let said = validate::why_no_token_works(mode, &config.auth);
        let fits = match (&said, reason) {
            (Some(said), Some(reason)) => said.contains(reason),
            (said, reason) => said.is_none() && reason.is_none(),
        };
        assert!(fits, "{mode} {algorithm} {key}: {said:?}");
    }
}

/// What the reference says of each configuration, word for word.
#[test]
fn a_server_starts_when_the_reference_does() {
    let mut differ = Vec::new();
    for row in section("security_identity_golden.json", "auth_startup", 423) {
        let document = json!({"auth": row["auth"], "server": {"host": row["host"]}});
        let read = UtermServerConfig::from_value(&ConfigValue::from(&document));
        let error = match read {
            Err(error) => Some(error.message()),
            Ok(mut config) => {
                let dir = tempfile::tempdir().unwrap();
                let options = DevIdpOptions {
                    token_path: Some(dir.path().join("token")),
                    clock: clock(),
                    ..DevIdpOptions::default()
                };
                let checked = validate_auth_config(&mut config, &options);
                checked.err().map(|error| error.to_string())
            }
        };
        if json!(error) != row["error"] {
            differ.push(format!("{} {}\n  {error:?}", row["host"], row["auth"]));
        }
    }
    assert!(
        differ.is_empty(),
        "{}:\n{}",
        differ.len(),
        differ.join("\n")
    );
}
