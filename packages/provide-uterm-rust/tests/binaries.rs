// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The installed binaries, run as processes: their usage, their exit codes,
//! and that `uterm-mcp` speaks MCP on its standard streams.

// Test helpers outside `#[test]` functions fail loudly, as the tests do.
#![allow(clippy::expect_used)]

use std::io::Write as _;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// Longest a binary may take; one that serves instead is killed.
const WAIT: Duration = Duration::from_secs(30);

/// Runs a binary in a directory of its own, where it must leave nothing.
fn run(binary: &str, args: &[&str]) -> Output {
    let home = tempfile::tempdir().expect("tempdir");
    let mut command = tokio::process::Command::new(binary);
    command
        .args(args)
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("UTERM_DEV_TOKEN_PATH", home.path().join("token"))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let ended = runtime.block_on(async { tokio::time::timeout(WAIT, command.output()).await });
    let out = ended.expect("it must end by itself").expect("spawn");
    let left = std::fs::read_dir(home.path()).expect("the directory");
    assert_eq!(left.count(), 0, "{binary} {args:?} wrote files");
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn uterm_lists_every_subcommand() {
    let out = run(env!("CARGO_BIN_EXE_uterm"), &["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = text(&out.stdout);
    for name in [
        "server", "proxy", "listen", "share", "tunnel", "inspect", "watch", "audit",
    ] {
        assert!(help.contains(name), "{name} missing from:\n{help}");
    }
}

/// The arguments that name each command of the tree.
fn commands(command: &clap::Command, path: &[String], found: &mut Vec<Vec<String>>) {
    found.push(path.to_vec());
    for child in command.get_subcommands() {
        let path = [path, &[child.get_name().to_owned()]].concat();
        commands(child, &path, found);
    }
}

#[test]
fn every_command_prints_its_help_without_starting() {
    let mut found = Vec::new();
    commands(&provide_uterm::cli::command(), &[], &mut found);
    assert!(found.len() > 8, "{found:?}");
    let mut runs: Vec<(&str, &str, Vec<String>)> = found
        .into_iter()
        .map(|path| (env!("CARGO_BIN_EXE_uterm"), "uterm", path))
        .collect();
    for (binary, name) in [
        (env!("CARGO_BIN_EXE_uterm-manager"), "uterm-manager"),
        (env!("CARGO_BIN_EXE_uterm-mcp"), "uterm-mcp"),
        (env!("CARGO_BIN_EXE_uterm-live-driver"), "uterm-live-driver"),
    ] {
        runs.push((binary, name, Vec::new()));
    }
    for (binary, name, path) in runs {
        for flag in ["--help", "-h"] {
            let args: Vec<&str> = path.iter().map(String::as_str).chain([flag]).collect();
            let out = run(binary, &args);
            let (said, errors) = (text(&out.stdout), text(&out.stderr));
            assert_eq!(out.status.code(), Some(0), "{name} {args:?}: {errors}");
            let usage = [&[name.to_owned()], &path[..]].concat().join(" ");
            assert!(
                said.contains(&format!("Usage: {usage}")),
                "{name} {args:?}:\n{said}"
            );
            assert_eq!(errors, "", "{name} {args:?}");
        }
    }
}

#[test]
fn uterm_usage_errors_exit_two() {
    let out = run(env!("CARGO_BIN_EXE_uterm"), &["no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
}

#[test]
fn uterm_audit_verify_reports_a_missing_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("absent.jsonl");
    let out = run(
        env!("CARGO_BIN_EXE_uterm"),
        &["audit", "verify", &missing.to_string_lossy()],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
}

#[test]
fn mcp_requires_a_url_and_a_known_role() {
    let binary = env!("CARGO_BIN_EXE_uterm-mcp");
    assert_eq!(run(binary, &[]).status.code(), Some(2));
    let out = run(binary, &["--url", "http://127.0.0.1:9", "--role", "root"]);
    assert_eq!(out.status.code(), Some(2));
    let out = run(
        binary,
        &["--url", "http://127.0.0.1:9", "--header", "novalue"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).starts_with("uterm-mcp: "));
    assert!(out.stdout.is_empty(), "stdout is reserved for the protocol");
}

#[test]
fn mcp_answers_initialize_on_stdio() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_uterm-mcp"))
        .args(["--url", "http://127.0.0.1:9"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    let request = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","#,
        r#""capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
        "\n"
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(request.as_bytes())
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let reply = text(&out.stdout);
    let first: serde_json::Value =
        serde_json::from_str(reply.lines().next().expect("a reply line")).expect("json");
    assert_eq!(first["id"], 1);
    assert!(first["result"]["serverInfo"]["name"].is_string(), "{reply}");
}

#[test]
fn manager_refuses_a_port_that_is_not_a_number() {
    let out = run(env!("CARGO_BIN_EXE_uterm-manager"), &["--port", "http"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).starts_with("uterm-manager: "),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(out.stdout.len(), 0);
}

#[test]
fn manager_prints_its_usage_without_starting() {
    for flag in ["--help", "-h"] {
        let out = run(env!("CARGO_BIN_EXE_uterm-manager"), &["--port", "0", flag]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let help = text(&out.stdout);
        for name in ["--host", "--port", "--log-level"] {
            assert!(help.contains(name), "{name} missing from:\n{help}");
        }
        assert!(out.stderr.is_empty(), "{}", text(&out.stderr));
    }
}

#[test]
fn manager_prints_its_version_without_starting() {
    let out = run(env!("CARGO_BIN_EXE_uterm-manager"), &["--version"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout).trim(),
        format!("uterm-manager {}", env!("CARGO_PKG_VERSION"))
    );
}
