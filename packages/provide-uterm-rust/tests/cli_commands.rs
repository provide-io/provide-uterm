// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The command tree: what is there, what is refused and how it is told, and
//! `uterm audit` (Go `root_test.go`, `auditcmd_test.go`, `auth` in
//! `coverage_test.go`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

mod cli_support;

use std::fmt::Write as _;
use std::sync::Arc;

use cli_support::uterm;
use proptest::prelude::*;
use provide_uterm::cli::{build_authenticator, command, execute, AuthBuildError, Console};
use provide_uterm::hub::new_real_clock;
use provide_uterm::serverauth::DevIdpOptions;
use provide_uterm::serverconfig::{IdentityProvider, Secret, UtermServerConfig};
use serde_json::Value;

const COMMANDS: [&str; 10] = [
    "proxy", "listen", "share", "tunnel", "inspect", "watch", "audit", "server", "gateway",
    "ssh-key",
];

fn long_options(name: &str) -> Vec<String> {
    let mut command = command();
    for name in name.split(' ') {
        command = command.find_subcommand(name).expect("subcommand").clone();
    }
    let options = command.get_arguments().filter_map(clap::Arg::get_long);
    options.map(str::to_owned).collect()
}

#[test]
fn the_tree_is_sound_and_has_the_reference_commands_and_options() {
    command().debug_assert();
    let command = command();
    let names: Vec<&str> = command
        .get_subcommands()
        .map(clap::Command::get_name)
        .collect();
    assert_eq!(names, COMMANDS);
    for (name, options) in [
        (
            "proxy",
            &["port", "bind", "path", "frontend-dir", "transport"][..],
        ),
        (
            "listen",
            &[
                "port",
                "ssh-port",
                "bind",
                "server-key",
                "color-mode",
                "text-encoding",
                "no-iac-negotiate",
                "authorized-keys",
                "require-authorized-keys",
                "allow-unauthenticated-ssh",
                "allow-unauthenticated-telnet",
            ],
        ),
        (
            "share",
            &["server", "token", "token-file", "attach", "display-name"],
        ),
        ("tunnel", &["server", "token", "token-file", "display-name"]),
        (
            "inspect",
            &[
                "server",
                "listen-port",
                "token",
                "token-file",
                "display-name",
                "intercept",
                "intercept-timeout",
                "intercept-timeout-action",
            ],
        ),
        ("watch", &["server", "layout", "token", "token-file"]),
        ("server", &["config", "host", "port", "frontend-dir"]),
        ("gateway init", &[]),
        (
            "gateway run",
            &["server", "id", "keys", "ca", "bind", "port"],
        ),
        (
            "ssh-key add",
            &[
                "name",
                "subject",
                "role",
                "days",
                "server",
                "ca",
                "token",
                "token-file",
            ],
        ),
        (
            "ssh-key list",
            &["all", "server", "ca", "token", "token-file"],
        ),
        ("ssh-key remove", &["server", "ca", "token", "token-file"]),
    ] {
        assert_eq!(long_options(name), options, "{name}");
    }
}

#[tokio::test]
async fn help_goes_to_the_output_and_does_not_show_a_token() {
    let (code, out, err) = uterm(&["--help"]).await;
    assert_eq!((code, err.as_str()), (0, ""));
    for name in COMMANDS {
        assert!(out.contains(&format!("\n  {name} ")), "{name}: {out}");
        let (code, out, _) = uterm(&[name, "--help"]).await;
        assert_eq!(code, 0, "{name}");
        assert!(out.contains(&format!("Usage: uterm {name}")), "{out}");
        let (_, given, _) = uterm(&[name, "--token", "s3cret", "--help"]).await;
        assert!(!given.contains("s3cret"));
    }
    let (code, out, _) = uterm(&["--version"]).await;
    assert_eq!(
        (code, out),
        (0, format!("uterm {}\n", env!("CARGO_PKG_VERSION")))
    );
}

#[tokio::test]
async fn arguments_that_make_no_sense_are_usage_errors() {
    for args in [
        &[][..],
        &["bogus"],
        &["tunnel"],
        &["tunnel", "80"],
        &["tunnel", "0", "-s", "http://x"],
        &["tunnel", "65536", "-s", "http://x"],
        &["tunnel", "-1", "-s", "http://x"],
        &["tunnel", "eighty", "-s", "http://x"],
        &[
            "inspect",
            "80",
            "-s",
            "http://x",
            "--intercept-timeout",
            "nan",
        ],
        &[
            "inspect",
            "80",
            "-s",
            "http://x",
            "--intercept-timeout",
            "inf",
        ],
        &[
            "inspect",
            "80",
            "-s",
            "http://x",
            "--intercept-timeout",
            "0",
        ],
        &[
            "inspect",
            "80",
            "-s",
            "http://x",
            "--intercept-timeout-action",
            "wait",
        ],
        &["watch", "t", "--layout", "sideways"],
        &["listen"],
        &["listen", "ws://x", "--color-mode", "neon"],
        &["listen", "ws://x", "--text-encoding", "ebcdic"],
        &["proxy", "h"],
        &["proxy", "h", "0"],
        &["proxy", "h", "23", "--path", "ws"],
        &["proxy", "h", "23", "--transport", "carrier-pigeon"],
        &["audit"],
        &["audit", "verify"],
        &["audit", "verify", "x", "--expected-seq", "1.5"],
        &["share", "-s", "http://x", "--attach", "ls"],
    ] {
        let (code, out, err) = uterm(args).await;
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {err}");
        assert!(
            err.starts_with("error: ") || err.contains("Usage: uterm"),
            "{args:?}: {err}"
        );
    }
}

#[tokio::test]
async fn an_option_can_be_shortened_while_it_is_the_only_one() {
    // As argparse allows.
    let (code, _, err) = uterm(&["audit", "verify", "/none", "--expected-s", "1"]).await;
    assert_eq!(code, 2);
    assert!(err.contains("must be given together"), "{err}");
    let (_, _, err) = uterm(&["audit", "verify", "/none", "--expected", "1"]).await;
    assert!(err.contains("unexpected argument"), "{err}");
}

#[test]
fn a_whole_process_run_yields_the_exit_code() {
    let out = cli_support::Captured::default();
    let console = Console::new(out.clone(), std::io::sink());
    assert_eq!(execute(["uterm", "--version"], &console), 0);
    assert!(out.text().starts_with("uterm "));
    assert_eq!(execute(["uterm", "nonsense"], &console), 2);
}

#[tokio::test]
async fn a_tunnel_id_alone_needs_a_server() {
    let (code, _, err) = uterm(&["watch", "bare-id"]).await;
    let want = "error: --server is required when passing a bare tunnel ID\n";
    assert_eq!((code, err.as_str()), (1, want));
    for tunnel in ["../x", "a b", "", "https://h/nothing"] {
        let (code, _, err) = uterm(&["watch", tunnel, "-s", "http://h"]).await;
        assert_eq!((code, err.as_str()), (1, "error: no tunnel ID in TUNNEL\n"));
    }
}

fn golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/auditchain_golden.json"
    );
    let text = std::fs::read_to_string(path).expect("golden");
    provide_uterm::pycompat::loads(&text).expect("json")
}

#[tokio::test]
async fn an_audit_log_is_verified_and_the_result_told() {
    let golden = golden();
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("audit.log");
    let shown = path.to_str().expect("UTF-8");
    for case in golden["verified"].as_array().expect("cases") {
        let mut log = String::new();
        for record in case["records"].as_array().expect("records") {
            writeln!(log, "{record}").expect("write");
        }
        std::fs::write(&path, log).expect("log");
        let mut args = vec!["audit".to_owned(), "verify".to_owned(), shown.to_owned()];
        if let Some(head) = case["expected_head"].as_array() {
            args.push(format!("--expected-seq={}", head[0]));
            args.push(format!(
                "--expected-hash={}",
                head[1].as_str().expect("hash")
            ));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = &case["result"];
        let or_none = |value: &Value| match value {
            Value::Null => "None".to_owned(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let want = if result["ok"] == true {
            format!(
                "OK: {} records, head seq={} hash={}\n",
                result["count"],
                or_none(&result["head_seq"]),
                or_none(&result["head_hash"])
            )
        } else {
            format!(
                "TAMPERED: {} at seq={}\n",
                or_none(&result["reason"]),
                or_none(&result["first_bad_seq"])
            )
        };
        let code = i32::from(result["ok"] != true);
        assert_eq!(
            uterm(&args).await,
            (code, want, String::new()),
            "{}",
            case["name"]
        );
    }
}

#[tokio::test]
async fn an_audit_log_that_is_not_there_does_not_verify() {
    let dir = tempfile::tempdir().expect("directory");
    let missing = dir.path().join("none");
    let (code, out, _) = uterm(&["audit", "verify", missing.to_str().expect("UTF-8")]).await;
    assert_eq!(
        (code, out.as_str()),
        (1, "TAMPERED: audit log not found at seq=None\n")
    );
    // Not the same as a log that is there and cannot be read.
    let (code, out, err) = uterm(&["audit", "verify", dir.path().to_str().expect("UTF-8")]).await;
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("error: cannot read "), "{err}");
}

fn configured() -> (UtermServerConfig, DevIdpOptions, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("directory");
    let options = DevIdpOptions {
        token_path: Some(dir.path().join("token")),
        ..DevIdpOptions::default()
    };
    let mut config = UtermServerConfig::default();
    "127.0.0.1".clone_into(&mut config.server.host);
    (config, options, dir)
}

#[tokio::test]
async fn a_development_token_is_issued_on_loopback_only() {
    let (mut config, options, _dir) = configured();
    config.auth.mode = " Dev_Token ".to_owned();
    let mut exposed = config.clone();
    let clock = new_real_clock();
    let built = build_authenticator(&mut config, None, &options, Arc::clone(&clock), None);
    let (_, token) = built.expect("identity provider");
    assert_eq!(token.expect("token").expose().split('.').count(), 3);
    assert_eq!(config.auth.mode, "jwt");

    exposed.server.host = "0.0.0.0".to_owned();
    let refused = build_authenticator(&mut exposed, None, &options, clock, None);
    assert!(matches!(refused.err(), Some(AuthBuildError::Config(_))));
}

#[tokio::test]
async fn a_webhook_decides_who_a_caller_is() {
    let (mut config, options, _dir) = configured();
    config.auth.mode = "jwt".to_owned();
    config.auth.identity_provider = IdentityProvider::Webhook;
    config.auth.webhook_idp_url = Some("https://idp.example.com/verify".to_owned());
    config.auth.webhook_idp_require_signed_response = false;
    let clock = new_real_clock();
    // Without a worker token nothing could connect.
    let refused = build_authenticator(&mut config, None, &options, Arc::clone(&clock), None);
    assert!(refused.is_err());
    let secret = |n: u8| Secret::new(format!("{n}").repeat(40));
    config.auth.worker_bearer_token = Some(secret(1));
    config.auth.webhook_idp_secret = Some(secret(2));
    config.auth.jwt_public_key_pem = Some(secret(3));
    let built = build_authenticator(&mut config, None, &options, clock, None);
    let (_, token) = built.expect("identity provider");
    assert!(token.is_none());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn no_arguments_make_parsing_panic(
        name in prop::sample::select(&COMMANDS[..]),
        rest in proptest::collection::vec(prop_oneof![
            "\\PC{0,8}", "--[a-z-]{0,12}(=.{0,4})?", "-?[0-9]{1,6}"
        ], 0..5),
    ) {
        let args = ["uterm", name].map(str::to_owned).into_iter().chain(rest);
        let _ = command().try_get_matches_from(args);
    }
}
