// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The installed binaries, run as processes: their usage, their exit codes,
//! and that `uterm-mcp` speaks MCP on its standard streams.

// Test helpers outside `#[test]` functions fail loudly, as the tests do.
#![allow(clippy::expect_used)]

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

fn run(binary: &str, args: &[&str]) -> Output {
    Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("spawn")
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

#[test]
fn uterm_usage_errors_exit_two() {
    let out = run(env!("CARGO_BIN_EXE_uterm"), &["no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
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
    assert!(out.stdout.is_empty());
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
