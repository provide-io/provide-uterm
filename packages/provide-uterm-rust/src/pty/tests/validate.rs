// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use super::*;

/// Runs `check` over (value, expected error or "").
fn table(check: fn(&str) -> Result<(), ValidationError>, cases: &[(&str, &str)]) {
    for (value, want) in cases {
        match check(value) {
            Ok(()) => assert_eq!(*want, "", "{value:?} was accepted"),
            Err(err) => {
                assert!(!want.is_empty(), "{value:?}: {err}");
                assert_err::<(), _>(Err(err), want);
            }
        }
    }
}

#[test]
fn commands() {
    let long = format!("/{}", "a".repeat(MAX_PATH_LEN));
    table(
        validate_command,
        &[
            ("/bin/echo", ""),
            ("", "must not be empty"),
            ("/bin/e\0cho", "null byte"),
            (&long, "command path too long"),
            ("echo", "absolute path"),
        ],
    );
}

#[test]
fn usernames() {
    let long = "a".repeat(MAX_USERNAME_LEN + 1);
    table(
        validate_username,
        &[
            ("alice.b-1_", ""),
            ("", "must not be empty"),
            ("al\0ice", "null byte"),
            (&long, "too long"),
            ("al ice", "invalid character"),
        ],
    );
}

#[test]
fn service_names() {
    let long = "s".repeat(MAX_SERVICE_LEN + 1);
    table(
        validate_service_name,
        &[
            ("provide-uterm", ""),
            ("", "must not be empty"),
            ("svc\0", "null byte"),
            (&long, "too long"),
            ("svc name", "invalid character"),
            ("../passwd", "invalid character"),
        ],
    );
}

#[test]
fn socket_paths() {
    table(
        validate_socket_path,
        &[
            ("/run/ok.sock", ""),
            ("/tmp/ok\0bad.sock", "null byte"),
            ("\0abstract", "null byte"),
            ("relative/path.sock", "absolute"),
        ],
    );
}

#[test]
fn environments() {
    let env = |key: &str, value: &str| validate_env(&BTreeMap::from([(key.into(), value.into())]));
    assert!(env("A", "1").is_ok());
    assert_err(env("A=B", "x"), "must not contain '='");
    assert_err(env("A\0", "x"), "null byte");
    assert_err(env("A", "x\0"), "null byte");
    assert!(env("A", &"v".repeat(MAX_ENV_VALUE_LEN)).is_ok());
    assert_err(env("A", &"v".repeat(MAX_ENV_VALUE_LEN + 1)), "too long");
    let many = (0..=MAX_ENV_KEYS)
        .map(|i| (format!("k{i}"), "v".into()))
        .collect();
    assert_err(validate_env(&many), "too many keys");
}

#[test]
fn arguments() {
    assert!(validate_args(&["-c".into(), String::new()]).is_ok());
    assert_err(validate_args(&["a\0b".into()]), "null byte");
    assert!(validate_args(&["a".repeat(MAX_ARG_LEN - 1)]).is_ok());
    assert_err(validate_args(&["a".repeat(MAX_ARG_LEN)]), "too long");
    assert_err(
        validate_args(&vec![String::new(); MAX_ARGS + 1]),
        "too many",
    );
}
