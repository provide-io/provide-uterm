// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

use super::*;
use crate::pty::connector::build_env;

fn build(extra: Value) -> Result<PtyConnector, PtyError> {
    let mut config = object(json!({"command": "/bin/sh"}));
    config.extend(object(extra));
    PtyConnector::new("s", "d", config)
}

#[test]
fn refuses_what_it_cannot_use() {
    for (config, want) in [
        (json!({"bogus": 1}), "unknown config keys"),
        (json!({"command": "sh"}), "absolute path"),
        (json!({"command": 123}), "command must be a string"),
        (json!({"command": null}), "command must be a string"),
        (json!({"username": "bad user"}), "invalid character"),
        (json!({"input_mode": "root"}), "invalid input_mode 'root'"),
        (json!({"input_mode": 1}), "invalid input_mode"),
        (json!({"env": {"A=B": "x"}}), "must not contain '='"),
        (json!({"env": [1]}), "env must be a map"),
        (
            json!({"env": {"A": 5}}),
            "env value for 'A' must be a string",
        ),
        (json!({"args": "-c true"}), "args must be a list"),
        (json!({"args": [["x"]]}), "args must be a list"),
        (json!({"args": ["a\0b"]}), "null byte"),
        (
            json!({"run_as_uid": "abc"}),
            "uid must be an integer from 0 to 4294967294; got 'abc'",
        ),
        (json!({"run_as_gid": "no"}), "gid must be an integer"),
        (json!({"run_as_uid": 1.5}), "uid must be an integer"),
        (json!({"run_as_uid": 1000.0}), "uid must be an integer"),
        (json!({"run_as_uid": [0]}), "got a list"),
        (json!({"run_as": true}), "run_as must be a string or an int"),
        (json!({"run_as": 0.0}), "run_as must be a string or an int"),
        (json!({"cols": []}), "cols must be an integer"),
        (json!({"cols": "wide"}), "cols must be an integer"),
        (json!({"cols": 0}), "cols must be between 1 and 65535"),
        (json!({"rows": 65536}), "rows must be between 1 and 65535"),
        (json!({"rows": -1}), "rows must be between 1 and 65535"),
    ] {
        assert_err(build(config), want);
    }
    assert_err(
        PtyConnector::new("s", "d", object(json!({"args": []}))),
        "requires 'command'",
    );
}

/// Go ignores these, and then runs the child as the server.
#[test]
fn a_user_of_the_wrong_type_is_not_ignored() {
    for key in ["username", "password"] {
        assert_err(build(json!({key: 1000})), "must be a string");
    }
}

/// Go narrows them to 32 bits when it drops privileges, which makes the first
/// uid 0; the second is "do not change" to setresuid.
#[test]
fn an_id_outside_the_kernels_range_is_refused() {
    for id in [1_i64 << 32, i64::from(u32::MAX), -1, i64::MIN] {
        assert_err(
            build(json!({"run_as_uid": id})),
            "uid must be an integer from 0",
        );
        assert_err(
            build(json!({"run_as_gid": id})),
            "gid must be an integer from 0",
        );
    }
    assert_err(build(json!({"run_as_uid": 1e300})), "uid must be");
}

#[test]
fn defaults() {
    let connector = build(json!({})).unwrap();
    assert_eq!(connector.input_mode(), InputMode::Open);
    assert_eq!(kinds(&[connector.snapshot()]), ["snapshot 80x24"]);
    let (args, run_as, env, inject) = connector.parts();
    assert!(args.is_empty() && env.is_empty() && !inject);
    assert_eq!(*run_as, ResolveOpts::default());
    // Null is an absent value.
    let connector = build(json!({
        "args": null, "env": null, "cols": null, "input_mode": null, "run_as": null,
        "run_as_uid": null, "inject": null, "username": "", "password": null,
    }));
    assert!(connector.is_ok());
}

#[test]
fn coercions() {
    let connector = build(json!({
        "args": ["-c", 7, "true"],
        "cols": 120.0,
        "rows": " 4_8 ",
        "inject": true,
        "input_mode": "hijack",
        "run_as_uid": 1000,
        "run_as_gid": 1000,
        "env": {"FOO": "bar"},
    }))
    .unwrap();
    assert_eq!(kinds(&[connector.snapshot()]), ["snapshot 120x48"]);
    assert_eq!(connector.input_mode(), InputMode::Hijack);
    let (args, run_as, env, inject) = connector.parts();
    assert_eq!(args, ["-c", "7", "true"]);
    assert_eq!(
        (run_as.run_as_uid, run_as.run_as_gid),
        (Some(1000), Some(1000))
    );
    assert_eq!(env["FOO"], "bar");
    assert!(inject);
}

#[test]
fn debug_output_holds_no_secret() {
    let connector = build(json!({
        "username": "ada", "password": "hunter2", "env": {"TOKEN": "hunter2"}, "args": ["hunter2"], // pragma: allowlist secret
    }))
    .unwrap();
    assert!(!format!("{connector:?}").contains("hunter2"));
}

#[test]
fn the_environment_is_layered() {
    let one = |key: &str, value: &str| BTreeMap::from([(key.to_owned(), value.to_owned())]);
    let user = ResolvedUser {
        uid: 1000,
        gid: 1000,
        home: "/home/x".into(),
        shell: "/bin/zsh".into(),
        name: "x".into(),
    };
    let pam: BTreeMap<_, _> = [("LOGNAME", "pam"), ("PAMVAR", "p"), ("EXTRA", "pam")]
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .into();
    let env = build_env(
        Some(&pam),
        Some(&user),
        &one("EXTRA", "e"),
        Some("/run/cap.sock"),
        None,
        false,
    );
    let get = |key: &str| env.get(std::ffi::OsStr::new(key)).and_then(|v| v.to_str());
    assert_eq!(get("LOGNAME"), Some("pam"));
    assert_eq!(get("PAMVAR"), Some("p"));
    assert_eq!(get("EXTRA"), Some("e"));
    assert_eq!(get("UTERM_CAPTURE_SOCKET"), Some("/run/cap.sock"));
    // The user's own values fill only what the server's environment lacks.
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/x".into());
    assert_eq!(get("HOME"), Some(home.as_str()));
    assert_eq!(
        get("LD_PRELOAD"),
        std::env::var("LD_PRELOAD").ok().as_deref()
    );
}

#[test]
fn a_capture_library_is_preloaded() {
    let library = Path::new("/opt/libcap.so");
    let env = |path, darwin| build_env(None, None, &BTreeMap::new(), path, Some(library), darwin);
    let has = |env: &BTreeMap<_, _>, key: &str| {
        env.get(std::ffi::OsStr::new(key)) == Some(&library.as_os_str().to_owned())
    };
    let linux = env(Some("/tmp/cap.sock"), false);
    assert!(has(&linux, "LD_PRELOAD") && !has(&linux, "DYLD_INSERT_LIBRARIES"));
    let darwin = env(Some("/tmp/cap.sock"), true);
    assert!(has(&darwin, "DYLD_INSERT_LIBRARIES") && !has(&darwin, "LD_PRELOAD"));
    assert_eq!(
        darwin[std::ffi::OsStr::new("DYLD_FORCE_FLAT_NAMESPACE")],
        "1"
    );
    // Without a socket to write to, there is nothing to preload.
    assert!(!has(&env(None, false), "LD_PRELOAD"));
}
